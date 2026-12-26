use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use vold::store::{normalize_key, HistoryRecord, SqliteStore, VoldStore};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn temp_db_path(label: &str) -> (PathBuf, PathBuf) {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("vold-db-{label}-{}-{}", std::process::id(), id));
    let _ = fs::remove_dir_all(&dir);
    (dir.clone(), dir.join("vold.db"))
}

#[test]
fn sqlite_wal_mode_permissions_and_normalization() {
    let (dir, db_path) = temp_db_path("wal");
    let store = SqliteStore::open(&db_path).unwrap();
    assert_eq!(store.journal_mode().unwrap().to_ascii_lowercase(), "wal");
    assert_eq!(
        fs::symlink_metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::symlink_metadata(&db_path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    assert_eq!(normalize_key("  Café,  Time! ").unwrap(), "café time");
    assert_eq!(normalize_key("Ｆｏｏ-Bar").unwrap(), "foo bar");
    assert!(normalize_key("!!!   ").is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn dictionary_and_literal_snippet_crud() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let d = store.dict_add("Cue-Em-You", "QEMU").unwrap();
    assert_eq!(d.spoken_norm, "cue em you");
    assert_eq!(d.canonical, "QEMU");
    assert_eq!(store.dict_list().unwrap().len(), 1);
    assert!(store.dict_remove("cue em you").unwrap());
    assert!(store.dict_list().unwrap().is_empty());

    // Literal multiline body with typographic quotes preserved byte-for-byte.
    let body = "“Bug”\nSteps:\n- one";
    let s = store.snippet_add("Bug Template!", body).unwrap();
    assert_eq!(s.trigger_norm, "bug template");
    assert_eq!(s.body, body);
    assert!(s.enabled);
    assert!(store.snippet_set_enabled("bug template", false).unwrap());
    assert!(!store.snippet_list().unwrap()[0].enabled);
    assert!(store.snippet_remove("BUG TEMPLATE").unwrap());
    assert!(store.snippet_list().unwrap().is_empty());
}

#[test]
fn history_disabled_by_default_and_skips_sensitive_utterances() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    let entry = HistoryRecord {
        id: 0,
        utterance_id: 10,
        mode: "ptt".into(),
        app_id: Some("obsidian".into()),
        profile: "document".into(),
        raw_asr: "canary".into(),
        final_text: "Canary.".into(),
        outcome: "PASTE_DISPATCHED".into(),
        fallback_used: false,
        created_at: 0,
    };

    // AT-32: history_enabled=false inserts 0 rows.
    assert_eq!(
        store.history_record_guarded(false, false, &entry).unwrap(),
        None
    );
    // Sensitive utterance inserts 0 rows even when history_enabled=true.
    assert_eq!(
        store.history_record_guarded(true, true, &entry).unwrap(),
        None
    );
    assert!(store.history_list(10).unwrap().is_empty());

    // Non-sensitive utterance with history_enabled=true is persisted and purgeable.
    assert!(store
        .history_record_guarded(true, false, &entry)
        .unwrap()
        .is_some());
    assert_eq!(store.history_list(10).unwrap().len(), 1);
    assert_eq!(store.history_purge().unwrap(), 1);
    assert!(store.history_list(10).unwrap().is_empty());
}

#[test]
fn v11_dict_add_with_case_persists_flag() {
    let (_dir, db_path) = temp_db_path("dict-ci");
    let mut store = SqliteStore::open(&db_path).unwrap();
    let ci = store.dict_add_with_case("vold", "V.O.L.D", true).unwrap();
    assert!(ci.case_insensitive);
    let exact = store.dict_add_with_case("vold", "V.O.L.D", false).unwrap();
    assert!(!exact.case_insensitive);
    let list = store.dict_list().unwrap();
    assert_eq!(list.len(), 1);
    assert!(!list[0].case_insensitive);
}

#[test]
fn test_ac9_private_learned_table_survives_restart() {
    let (dir, path) = temp_db_path("learn-ac9");
    drop(SqliteStore::open(&path).unwrap());
    drop(SqliteStore::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'learned_phrases'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1);
    drop(conn);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn pre_group_undo_survives_upgrade_and_new_teach_replaces_all_undo_rows() {
    let (dir, path) = temp_db_path("teach-upgrade");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE learned_phrases (spoken_norm TEXT PRIMARY KEY NOT NULL, replacement TEXT NOT NULL);
         CREATE TABLE learned_undo (singleton INTEGER PRIMARY KEY CHECK(singleton = 1), spoken_norm TEXT NOT NULL, previous TEXT);
         INSERT INTO learned_phrases VALUES ('cash', 'cache');
         INSERT INTO learned_undo VALUES (1, 'cash', 'prior');"
    ).unwrap();
    drop(db);
    let mut store = SqliteStore::open(&path).unwrap();
    assert!(store.learned_undo_available().unwrap());
    assert!(store.undo_learned_phrase().unwrap());
    assert_eq!(
        store.learned_phrases().unwrap(),
        [("cash".into(), "prior".into())]
    );
    store.learn_phrase("cash", "cache").unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "INSERT INTO learned_phrases VALUES ('male', 'mail');
         INSERT INTO learned_undo_extra (spoken_norm,previous) VALUES ('male',NULL);",
    )
    .unwrap();
    drop(db);
    store.learn_phrase("flower", "flour").unwrap();
    drop(store);
    let mut store = SqliteStore::open(&path).unwrap();
    assert!(store.undo_learned_phrase().unwrap());
    assert_eq!(
        store.learned_phrases().unwrap(),
        [
            ("cash".into(), "cache".into()),
            ("male".into(), "mail".into())
        ]
    );
    assert!(!store.undo_learned_phrase().unwrap());
    drop(store);
    fs::remove_dir_all(dir).unwrap();
}
