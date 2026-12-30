//! SQLite WAL implementation of `VoldStore` (`§8.4`, `R4`, `R5`, `AT-32`).
use super::{DictionaryRecord, HistoryRecord, SnippetRecord, StoreError, VoldStore, SCHEMA_SQL};
use crate::ipc::ensure_private_dir;
use rusqlite::{params, Connection, OptionalExtension};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use unicode_normalization::UnicodeNormalization;

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Normalize dictionary/snippet lookup keys with NFKC, lowercasing, punctuation stripping, and collapsed whitespace.
pub fn normalize_key(input: &str) -> Result<String, StoreError> {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.nfkc().flat_map(|c| c.to_lowercase()) {
        if ch.is_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if (ch.is_whitespace() || ch.is_ascii_punctuation()) && !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    let trimmed = out.trim().to_string();
    if trimmed.is_empty() {
        Err(StoreError::InvalidInput)
    } else {
        Ok(trimmed)
    }
}

fn db_err(err: rusqlite::Error) -> StoreError {
    // Redact SQL parameter contents (`R4`).
    StoreError::Database(match err {
        rusqlite::Error::SqliteFailure(code, _) => format!("sqlite code {:?}", code.code),
        _ => "sqlite operation failed".into(),
    })
}

pub struct SqliteStore {
    conn: Connection,
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            ensure_private_dir(parent).map_err(|e| StoreError::Database(e.to_string()))?;
        }
        let conn = Connection::open(path).map_err(db_err)?;
        if path.exists() {
            let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
        }
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory().map_err(db_err)?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, StoreError> {
        conn.busy_timeout(Duration::from_millis(10))
            .map_err(db_err)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(db_err)?;
        conn.execute_batch(SCHEMA_SQL).map_err(db_err)?;
        Ok(Self { conn })
    }

    /// Persist only a bounded phrase pair, never the surrounding passage.
    pub fn learn_phrase(&mut self, spoken: &str, replacement: &str) -> Result<(), StoreError> {
        let tx = self.conn.transaction().map_err(db_err)?;
        Self::write_pair(&tx, spoken, replacement, None, true)?;
        tx.commit().map_err(db_err)
    }

    /// A selection is one transaction and one undo, including mixed inserts and
    /// replacements. Later validation failures roll back earlier writes.
    pub(crate) fn teach_phrases(
        &mut self,
        pairs: &[(String, String)],
        deadline: std::time::Instant,
    ) -> Result<(), StoreError> {
        if !(1..=super::MAX_TEACH_EDITS).contains(&pairs.len()) {
            return Err(StoreError::InvalidInput);
        }
        let tx = self.conn.transaction().map_err(db_err)?;
        for (index, (spoken, replacement)) in pairs.iter().enumerate() {
            if !crate::cleanup::learned_pair_eligible(spoken, replacement) {
                return Err(StoreError::InvalidInput);
            }
            Self::write_pair(&tx, spoken, replacement, Some(deadline), index == 0)?;
        }
        tx.commit().map_err(db_err)
    }

    fn write_pair(
        tx: &rusqlite::Transaction<'_>,
        spoken: &str,
        replacement: &str,
        deadline: Option<std::time::Instant>,
        first: bool,
    ) -> Result<(), StoreError> {
        fn valid(s: &str) -> bool {
            !s.trim().is_empty()
                && s.len() <= 128
                && (1..=8).contains(&s.split_whitespace().count())
                && s.split_whitespace().all(|word| normalize_key(word).is_ok())
                && s.split_whitespace()
                    .collect::<Vec<_>>()
                    .windows(2)
                    .all(|pair| {
                        let core = |c: char| {
                            c.is_alphanumeric() || unicode_normalization::char::is_combining_mark(c)
                        };
                        pair[0].chars().last().is_some_and(core)
                            && pair[1].chars().next().is_some_and(core)
                    })
        }
        if !valid(spoken) || !valid(replacement) {
            return Err(StoreError::InvalidInput);
        }
        let normalized: String = spoken.nfkc().flat_map(char::to_lowercase).collect();
        let key = normalized
            .trim_matches(|c: char| !c.is_alphanumeric())
            .to_string();
        if key.is_empty() {
            return Err(StoreError::InvalidInput);
        }
        if key.len() > 128 || key.split_whitespace().count() > 8 {
            return Err(StoreError::InvalidInput);
        }
        if let Some(until) = deadline {
            fn tokens(value: &str) -> Vec<String> {
                value
                    .split_whitespace()
                    .filter_map(|word| normalize_key(word).ok())
                    .collect()
            }
            fn overlaps(left: &[String], right: &[String]) -> bool {
                let (short, long) = if left.len() < right.len() {
                    (left, right)
                } else {
                    (right, left)
                };
                !short.is_empty()
                    && (long.windows(short.len()).any(|w| w == short)
                        || (1..short.len()).any(|n| {
                            long.ends_with(&short[..n])
                                || long.starts_with(&short[short.len() - n..])
                        }))
            }
            let spoken_tokens = tokens(spoken);
            let replacement_tokens = tokens(replacement);
            let manual: Vec<String> = {
                let mut stmt = tx
                .prepare("SELECT spoken_norm FROM dictionary UNION SELECT trigger_norm FROM snippets")
                .map_err(db_err)?;
                let rows = stmt
                    .query_map([], |row| row.get(0))
                    .map_err(db_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(db_err)?;
                rows
            };
            if manual
                .iter()
                .any(|entry| overlaps(&spoken_tokens, &tokens(entry)))
            {
                return Err(StoreError::InvalidInput);
            }
            let existing: Vec<(String, String)> = {
                let mut stmt = tx
                    .prepare("SELECT spoken_norm, replacement FROM learned_phrases")
                    .map_err(db_err)?;
                let rows = stmt
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                    .map_err(db_err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(db_err)?;
                rows
            };
            if existing.iter().any(|(trigger, value)| {
                let different = trigger != &key;
                let trigger = tokens(trigger);
                let value = tokens(value);
                (different && overlaps(&spoken_tokens, &trigger))
                    || (trigger != spoken_tokens && overlaps(&spoken_tokens, &value))
                    || (trigger != spoken_tokens && overlaps(&replacement_tokens, &trigger))
            }) {
                return Err(StoreError::InvalidInput);
            }
            if std::time::Instant::now() >= until {
                return Err(StoreError::Database("Teach timed out".into()));
            }
        }
        let exists: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM learned_phrases WHERE spoken_norm = ?1)",
                params![key],
                |r| r.get(0),
            )
            .map_err(db_err)?;
        let count: i64 = tx
            .query_row("SELECT count(*) FROM learned_phrases", [], |r| r.get(0))
            .map_err(db_err)?;
        if !exists && count >= 1024 {
            return Err(StoreError::InvalidInput);
        }
        let previous: Option<String> = tx
            .query_row(
                "SELECT replacement FROM learned_phrases WHERE spoken_norm = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        if first {
            // Removing the previous parent also removes its additional rows.
            tx.execute("DELETE FROM learned_undo WHERE singleton = 1", [])
                .map_err(db_err)?;
            tx.execute(
                "INSERT INTO learned_undo (singleton, spoken_norm, previous) VALUES (1, ?1, ?2)",
                params![key, previous],
            )
            .map_err(db_err)?;
        } else {
            tx.execute(
                "INSERT INTO learned_undo_extra (spoken_norm, previous) VALUES (?1, ?2)",
                params![key, previous],
            )
            .map_err(db_err)?;
        }
        tx.execute("INSERT INTO learned_phrases (spoken_norm, replacement) VALUES (?1, ?2) ON CONFLICT(spoken_norm) DO UPDATE SET replacement = excluded.replacement", params![key, replacement]).map_err(db_err)?;
        if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
            return Err(StoreError::Database("Teach timed out".into()));
        }
        Ok(())
    }

    pub fn learned_phrases(&self) -> Result<Vec<(String, String)>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT spoken_norm, replacement FROM learned_phrases ORDER BY spoken_norm")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    pub fn learned_count(&self) -> Result<u64, StoreError> {
        self.conn
            .query_row("SELECT COUNT(*) FROM learned_phrases", [], |row| row.get(0))
            .map_err(db_err)
    }

    pub fn undo_learned_phrase(&mut self) -> Result<bool, StoreError> {
        let tx = self.conn.transaction().map_err(db_err)?;
        let undo = {
            let mut stmt = tx.prepare(
                "SELECT spoken_norm, previous FROM learned_undo WHERE singleton = 1
                 UNION ALL SELECT spoken_norm, previous FROM learned_undo_extra WHERE singleton = 1"
            ).map_err(db_err)?;
            let rows = stmt
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
                })
                .map_err(db_err)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(db_err)?
        };
        if undo.is_empty() {
            return Ok(false);
        }
        for (key, previous) in undo {
            if let Some(value) = previous {
                tx.execute("INSERT INTO learned_phrases (spoken_norm, replacement) VALUES (?1, ?2) ON CONFLICT(spoken_norm) DO UPDATE SET replacement = excluded.replacement", params![key, value]).map_err(db_err)?;
            } else {
                tx.execute(
                    "DELETE FROM learned_phrases WHERE spoken_norm = ?1",
                    params![key],
                )
                .map_err(db_err)?;
            }
        }
        tx.execute("DELETE FROM learned_undo WHERE singleton = 1", [])
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(true)
    }

    pub fn learned_undo_available(&self) -> Result<bool, StoreError> {
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM learned_undo WHERE singleton = 1)",
                [],
                |row| row.get(0),
            )
            .map_err(db_err)
    }

    pub fn journal_mode(&self) -> Result<String, StoreError> {
        self.conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get::<_, String>(0))
            .map_err(db_err)
    }

    /// Privacy-guarded history insertion (`AT-32`, `REQ-PRV-02`).
    /// Never writes rows when history is disabled or the utterance is sensitive.
    pub fn history_record_guarded(
        &mut self,
        history_enabled: bool,
        sensitive: bool,
        entry: &HistoryRecord,
    ) -> Result<Option<i64>, StoreError> {
        if !history_enabled || sensitive {
            return Ok(None);
        }
        let id = self.history_record(entry)?;
        Ok(Some(id))
    }
}

impl VoldStore for SqliteStore {
    fn dict_add(&mut self, spoken: &str, canonical: &str) -> Result<DictionaryRecord, StoreError> {
        self.dict_add_with_case(spoken, canonical, true)
    }

    fn dict_add_with_case(
        &mut self,
        spoken: &str,
        canonical: &str,
        case_insensitive: bool,
    ) -> Result<DictionaryRecord, StoreError> {
        let spoken_norm = normalize_key(spoken)?;
        if canonical.trim().is_empty() {
            return Err(StoreError::InvalidInput);
        }
        let created_at = unix_now_secs();
        let ci_val: i64 = if case_insensitive { 1 } else { 0 };
        let tx = self.conn.transaction().map_err(db_err)?;
        tx.execute(
            "INSERT INTO dictionary (spoken_norm, canonical, case_insensitive, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(spoken_norm) DO UPDATE SET
                canonical = excluded.canonical,
                case_insensitive = excluded.case_insensitive,
                created_at = excluded.created_at",
            params![spoken_norm, canonical, ci_val, created_at],
        )
        .map_err(db_err)?;
        let record = tx
            .query_row(
                "SELECT id, spoken_norm, canonical, case_insensitive, created_at
                 FROM dictionary WHERE spoken_norm = ?1",
                params![spoken_norm],
                |row| {
                    Ok(DictionaryRecord {
                        id: row.get(0)?,
                        spoken_norm: row.get(1)?,
                        canonical: row.get(2)?,
                        case_insensitive: row.get::<_, i64>(3)? != 0,
                        created_at: row.get(4)?,
                    })
                },
            )
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(record)
    }

    fn dict_remove(&mut self, spoken: &str) -> Result<bool, StoreError> {
        let spoken_norm = normalize_key(spoken)?;
        let deleted = self
            .conn
            .execute(
                "DELETE FROM dictionary WHERE spoken_norm = ?1",
                params![spoken_norm],
            )
            .map_err(db_err)?;
        Ok(deleted > 0)
    }

    fn dict_list(&self) -> Result<Vec<DictionaryRecord>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, spoken_norm, canonical, case_insensitive, created_at
                 FROM dictionary ORDER BY spoken_norm ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(DictionaryRecord {
                    id: row.get(0)?,
                    spoken_norm: row.get(1)?,
                    canonical: row.get(2)?,
                    case_insensitive: row.get::<_, i64>(3)? != 0,
                    created_at: row.get(4)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    fn snippet_add(&mut self, trigger: &str, body: &str) -> Result<SnippetRecord, StoreError> {
        let trigger_norm = normalize_key(trigger)?;
        if body.is_empty() {
            return Err(StoreError::InvalidInput);
        }
        let created_at = unix_now_secs();
        let tx = self.conn.transaction().map_err(db_err)?;
        // Preserve `body` byte-for-byte literally (`REQ-CTX-04`).
        tx.execute(
            "INSERT INTO snippets (trigger_norm, body, enabled, created_at)
             VALUES (?1, ?2, 1, ?3)
             ON CONFLICT(trigger_norm) DO UPDATE SET
                body = excluded.body,
                enabled = 1,
                created_at = excluded.created_at",
            params![trigger_norm, body, created_at],
        )
        .map_err(db_err)?;
        let record = tx
            .query_row(
                "SELECT id, trigger_norm, body, enabled, created_at
                 FROM snippets WHERE trigger_norm = ?1",
                params![trigger_norm],
                |row| {
                    Ok(SnippetRecord {
                        id: row.get(0)?,
                        trigger_norm: row.get(1)?,
                        body: row.get(2)?,
                        enabled: row.get::<_, i64>(3)? != 0,
                        created_at: row.get(4)?,
                    })
                },
            )
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(record)
    }

    fn snippet_remove(&mut self, trigger: &str) -> Result<bool, StoreError> {
        let trigger_norm = normalize_key(trigger)?;
        let deleted = self
            .conn
            .execute(
                "DELETE FROM snippets WHERE trigger_norm = ?1",
                params![trigger_norm],
            )
            .map_err(db_err)?;
        Ok(deleted > 0)
    }

    fn snippet_set_enabled(&mut self, trigger: &str, enabled: bool) -> Result<bool, StoreError> {
        let trigger_norm = normalize_key(trigger)?;
        let updated = self
            .conn
            .execute(
                "UPDATE snippets SET enabled = ?1 WHERE trigger_norm = ?2",
                params![i64::from(enabled), trigger_norm],
            )
            .map_err(db_err)?;
        Ok(updated > 0)
    }

    fn snippet_list(&self) -> Result<Vec<SnippetRecord>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, trigger_norm, body, enabled, created_at
                 FROM snippets ORDER BY trigger_norm ASC",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SnippetRecord {
                    id: row.get(0)?,
                    trigger_norm: row.get(1)?,
                    body: row.get(2)?,
                    enabled: row.get::<_, i64>(3)? != 0,
                    created_at: row.get(4)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    fn history_record(&mut self, entry: &HistoryRecord) -> Result<i64, StoreError> {
        let created_at = if entry.created_at == 0 {
            unix_now_secs()
        } else {
            entry.created_at
        };
        self.conn
            .execute(
                "INSERT INTO history (
                    utterance_id, mode, app_id, profile, raw_asr, final_text, outcome, fallback_used, created_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    entry.utterance_id as i64,
                    entry.mode,
                    entry.app_id,
                    entry.profile,
                    entry.raw_asr,
                    entry.final_text,
                    entry.outcome,
                    i64::from(entry.fallback_used),
                    created_at
                ],
            )
            .map_err(db_err)?;
        Ok(self.conn.last_insert_rowid())
    }

    fn history_list(&self, limit: u32) -> Result<Vec<HistoryRecord>, StoreError> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, utterance_id, mode, app_id, profile, raw_asr, final_text, outcome, fallback_used, created_at
                 FROM history ORDER BY id DESC LIMIT ?1",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![limit], |row| {
                Ok(HistoryRecord {
                    id: row.get(0)?,
                    utterance_id: row.get::<_, i64>(1)? as u64,
                    mode: row.get(2)?,
                    app_id: row.get(3)?,
                    profile: row.get(4)?,
                    raw_asr: row.get(5)?,
                    final_text: row.get(6)?,
                    outcome: row.get(7)?,
                    fallback_used: row.get::<_, i64>(8)? != 0,
                    created_at: row.get(9)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(db_err)
    }

    fn history_purge(&mut self) -> Result<u64, StoreError> {
        let deleted = self
            .conn
            .execute("DELETE FROM history", [])
            .map_err(db_err)?;
        Ok(deleted as u64)
    }
}

#[cfg(test)]
mod learned_tests {
    use super::*;

    #[test]
    fn undo_restores_overwrite_and_removes_insert_across_restart_without_touching_dictionary() {
        let dir = std::env::temp_dir().join(format!("vold-undo-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        {
            let mut store = SqliteStore::open(&path).unwrap();
            store.dict_add("blue berry", "Manual").unwrap();
            store.learn_phrase("blue berry", "First").unwrap();
            store.learn_phrase("blue berry", "Second").unwrap();
        }
        {
            let mut store = SqliteStore::open(&path).unwrap();
            assert!(store.undo_learned_phrase().unwrap());
            assert_eq!(
                store.learned_phrases().unwrap(),
                vec![("blue berry".into(), "First".into())]
            );
            assert!(!store.undo_learned_phrase().unwrap());
            assert_eq!(store.dict_list().unwrap()[0].canonical, "Manual");
            store.learn_phrase("red berry", "RedBerry").unwrap();
        }
        {
            let mut store = SqliteStore::open(&path).unwrap();
            assert!(store.undo_learned_phrase().unwrap());
            assert_eq!(
                store.learned_phrases().unwrap(),
                vec![("blue berry".into(), "First".into())]
            );
            assert!(!store.undo_learned_phrase().unwrap());
            assert_eq!(store.dict_list().unwrap()[0].canonical, "Manual");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn learned_keys_preserve_internal_punctuation_across_reopen() {
        let dir = std::env::temp_dir().join(format!("vold-key-test-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        {
            let mut store = SqliteStore::open(&path).unwrap();
            store.learn_phrase("‘Ｒｅ-sign’", "renew").unwrap();
            store.learn_phrase("re sign", "redo").unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        let rows: Vec<(String, String)> = store
            .conn
            .prepare("SELECT spoken_norm, replacement FROM learned_phrases ORDER BY spoken_norm")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            rows,
            vec![
                ("re sign".into(), "redo".into()),
                ("re-sign".into(), "renew".into())
            ]
        );
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn reject_boundary_punctuation_without_losing_legacy_undo() {
        let dir = std::env::temp_dir().join(format!("vold-legacy-boundary-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        {
            let mut store = SqliteStore::open(&path).unwrap();
            assert!(store.learn_phrase("silent. Rain", "Climate").is_err());
            assert!(store
                .learn_phrase("silent rain", "Climate. Change")
                .is_err());
            store.conn.execute("INSERT INTO learned_phrases (spoken_norm, replacement) VALUES ('silent. rain', 'Climate')", []).unwrap();
            store.learn_phrase("silent rain", "Weather").unwrap();
            assert!(store.undo_learned_phrase().unwrap());
        }
        let store = SqliteStore::open(&path).unwrap();
        let entries: Vec<_> = store
            .learned_phrases()
            .unwrap()
            .into_iter()
            .map(|(a, b)| crate::cleanup::Entry::learned(&a, &b))
            .collect();
        let prepared = crate::cleanup::PreparedText::new(
            "silent rain",
            crate::cleanup::Profile::Prompt,
            &entries,
        )
        .unwrap();
        assert_eq!(
            prepared.finish(prepared.input(), "stop").unwrap(),
            "silent rain"
        );
        assert_eq!(prepared.fallback().unwrap(), "silent rain");
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn protected_forms_survive_restart_in_both_cleanup_paths() {
        let dir =
            std::env::temp_dir().join(format!("vold-protected-restart-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        let words = [
            "quadrillionths",
            "thirds",
            "fifths",
            "twentieths",
            "hundredths",
            "thousandths",
            "millionths",
            "quadrillion",
            "quadrillionth",
            "quintillions",
            "sextillionth",
            "milliards",
            "trillions",
            "hundreds",
            "thousands",
            "wonʼt",
            "don‘t",
            "twenty‐one",
            "twenty‑one",
            "twenty‒one",
            "twenty–one",
            "twenty—one",
            "twenty−one",
            "won‛t",
            "don‚t",
        ];
        for word in words {
            for (source, replacement, input) in [(word, "Alpha", word), ("Alpha", word, "Alpha")] {
                {
                    let mut store = SqliteStore::open(&path).unwrap();
                    store.learn_phrase(source, replacement).unwrap();
                }
                let mut store = SqliteStore::open(&path).unwrap();
                let entries: Vec<_> = store
                    .learned_phrases()
                    .unwrap()
                    .into_iter()
                    .map(|(a, b)| crate::cleanup::Entry::learned(&a, &b))
                    .collect();
                let prepared = crate::cleanup::PreparedText::new(
                    input,
                    crate::cleanup::Profile::Document,
                    &entries,
                )
                .unwrap();
                assert_eq!(
                    prepared.finish(prepared.input(), "stop").unwrap(),
                    format!("{input} "),
                    "{word}"
                );
                assert_eq!(prepared.fallback().unwrap(), format!("{input} "), "{word}");
                assert!(store.undo_learned_phrase().unwrap());
            }
            {
                let mut store = SqliteStore::open(&path).unwrap();
                store.learn_phrase(word, "Alpha").unwrap();
            }
            let mut store = SqliteStore::open(&path).unwrap();
            let entries: Vec<_> = store
                .learned_phrases()
                .unwrap()
                .into_iter()
                .map(|(a, b)| crate::cleanup::Entry::learned(&a, &b))
                .collect();
            let input = format!("five {word} of a gram");
            let prepared = crate::cleanup::PreparedText::new(
                &input,
                crate::cleanup::Profile::Document,
                &entries,
            )
            .unwrap();
            assert_eq!(
                prepared.finish(prepared.input(), "stop").unwrap(),
                format!("{input} "),
                "{word}"
            );
            assert_eq!(prepared.fallback().unwrap(), format!("{input} "), "{word}");
            assert!(store.undo_learned_phrase().unwrap());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ordinary_corrections_survive_restart_with_unicode_hyphens() {
        let dir = std::env::temp_dir().join(format!("vold-hyphen-positive-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        for (source, replacement) in [
            ("blue berry", "BlueBerry"),
            ("re‐sign", "renew"),
            ("renew", "re‐sign"),
        ] {
            {
                let mut store = SqliteStore::open(&path).unwrap();
                store.learn_phrase(source, replacement).unwrap();
            }
            let mut store = SqliteStore::open(&path).unwrap();
            let entries: Vec<_> = store
                .learned_phrases()
                .unwrap()
                .into_iter()
                .map(|(a, b)| crate::cleanup::Entry::learned(&a, &b))
                .collect();
            let prepared = crate::cleanup::PreparedText::new(
                source,
                crate::cleanup::Profile::Document,
                &entries,
            )
            .unwrap();
            assert_eq!(
                prepared.finish(prepared.input(), "stop").unwrap(),
                format!("{replacement} ")
            );
            assert_eq!(prepared.fallback().unwrap(), format!("{replacement} "));
            assert!(store.undo_learned_phrase().unwrap());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn learning_limits_are_enforced() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        assert!(store.learn_phrase("valid", "!").is_err());
        assert!(store.learn_phrase("valid", &"x".repeat(129)).is_err());
        assert!(store
            .learn_phrase("valid", "one two three four five six seven eight nine")
            .is_err());
        let expanded = "Ⅷ".repeat(33);
        assert!(expanded.len() <= 128);
        assert!(normalize_key(&expanded).unwrap().len() > 128);
        assert!(store.learn_phrase(&expanded, "valid").is_err());
        for i in 0..1024 {
            store.learn_phrase(&format!("key{i}"), "valid").unwrap();
        }
        assert!(store.learn_phrase("overflow", "valid").is_err());
        assert!(store.learn_phrase("key0", "updated").is_ok());
    }

    #[test]
    fn learned_phrase_survives_reopen_without_passage_or_history() {
        let dir = std::env::temp_dir().join(format!(
            "vold-learned-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("store.sqlite");
        {
            let mut store = SqliteStore::open(&path).unwrap();
            store.learn_phrase("BLUE berry", "Blueberry").unwrap();
            store.learn_phrase("blue berry", "blueBerry").unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        let rows: Vec<(String, String)> = store
            .conn
            .prepare("SELECT spoken_norm, replacement FROM learned_phrases")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows, vec![("blue berry".into(), "blueBerry".into())]);
        assert!(store.history_list(10).unwrap().is_empty());
        assert!(store.dict_list().unwrap().is_empty());
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
