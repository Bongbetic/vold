//! SQLite WAL implementation of `VoldStore` (`§8.4`, `R4`, `R5`, `AT-32`).
use super::{DictionaryRecord, HistoryRecord, SnippetRecord, StoreError, VoldStore, SCHEMA_SQL};
use crate::ipc::ensure_private_dir;
use rusqlite::{params, Connection};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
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
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;",
        )
        .map_err(db_err)?;
        conn.execute_batch(SCHEMA_SQL).map_err(db_err)?;
        Ok(Self { conn })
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
