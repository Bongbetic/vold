//! SQLite WAL persistence contract matching SRS §8.4 verbatim.
pub mod sqlite;

pub use sqlite::{normalize_key, SqliteStore};

pub(crate) const MAX_TEACH_EDITS: usize = 8;

pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS learned_phrases (
    spoken_norm TEXT PRIMARY KEY NOT NULL,
    replacement TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS learned_undo (
    singleton INTEGER PRIMARY KEY CHECK(singleton = 1),
    spoken_norm TEXT NOT NULL,
    previous TEXT
);

CREATE TABLE IF NOT EXISTS learned_undo_extra (
    spoken_norm TEXT PRIMARY KEY NOT NULL,
    previous TEXT,
    singleton INTEGER NOT NULL DEFAULT 1 REFERENCES learned_undo(singleton) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS dictionary (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    spoken_norm TEXT NOT NULL UNIQUE,
    canonical TEXT NOT NULL,
    case_insensitive INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS snippets (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    trigger_norm TEXT NOT NULL UNIQUE,
    body TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS history (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    utterance_id INTEGER NOT NULL,
    mode TEXT NOT NULL,
    app_id TEXT,
    profile TEXT NOT NULL,
    raw_asr TEXT NOT NULL,
    final_text TEXT NOT NULL,
    outcome TEXT NOT NULL,
    fallback_used INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DictionaryRecord {
    pub id: i64,
    pub spoken_norm: String,
    pub canonical: String,
    pub case_insensitive: bool,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetRecord {
    pub id: i64,
    pub trigger_norm: String,
    pub body: String,
    pub enabled: bool,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryRecord {
    pub id: i64,
    pub utterance_id: u64,
    pub mode: String,
    pub app_id: Option<String>,
    pub profile: String,
    pub raw_asr: String,
    pub final_text: String,
    pub outcome: String,
    pub fallback_used: bool,
    pub created_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    NotFound,
    InvalidInput,
    Database(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("record not found"),
            Self::InvalidInput => f.write_str("invalid store input"),
            Self::Database(msg) => write!(f, "database error: {msg}"),
        }
    }
}

impl std::error::Error for StoreError {}

pub trait VoldStore {
    fn dict_add(&mut self, spoken: &str, canonical: &str) -> Result<DictionaryRecord, StoreError>;
    fn dict_add_with_case(
        &mut self,
        spoken: &str,
        canonical: &str,
        case_insensitive: bool,
    ) -> Result<DictionaryRecord, StoreError> {
        let _ = case_insensitive;
        self.dict_add(spoken, canonical)
    }
    fn dict_remove(&mut self, spoken: &str) -> Result<bool, StoreError>;
    fn dict_list(&self) -> Result<Vec<DictionaryRecord>, StoreError>;
    fn snippet_add(&mut self, trigger: &str, body: &str) -> Result<SnippetRecord, StoreError>;
    fn snippet_remove(&mut self, trigger: &str) -> Result<bool, StoreError>;
    fn snippet_set_enabled(&mut self, trigger: &str, enabled: bool) -> Result<bool, StoreError>;
    fn snippet_list(&self) -> Result<Vec<SnippetRecord>, StoreError>;
    fn history_record(&mut self, entry: &HistoryRecord) -> Result<i64, StoreError>;
    fn history_list(&self, limit: u32) -> Result<Vec<HistoryRecord>, StoreError>;
    fn history_purge(&mut self) -> Result<u64, StoreError>;
}
