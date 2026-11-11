use std::fmt;

#[derive(Debug)]
pub enum MemError {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    Json(serde_json::Error),
    /// The store was written by a newer schema. Nothing was changed.
    FutureSchema { found: i64, supported: i64 },
    /// An existing file/schema is not a store this build can open or migrate.
    Incompatible(String),
    /// A version check (CAS) failed. The caller must re-read and decide again.
    Conflict {
        entity: &'static str,
        id: String,
        expected: i64,
        found: Option<i64>,
    },
    NotFound { entity: &'static str, id: String },
    /// A turn must be marked delivered after spawn/prepare before it may complete.
    NotDelivered,
    AlreadyCompleted,
    Cancelled,
    Invalid(String),
    /// Input was deliberately not persisted (secret, hidden reasoning, ambiguous command).
    Skipped(String),
    /// Busy/locked after bounded retries. Ordinary product work continues without memory.
    Busy(String),
    Engine(String),
    Verify(String),
}

impl fmt::Display for MemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MemError::Sqlite(e) => write!(f, "sqlite: {e}"),
            MemError::Io(e) => write!(f, "io: {e}"),
            MemError::Json(e) => write!(f, "json: {e}"),
            MemError::FutureSchema { found, supported } => write!(
                f,
                "store schema {found} is newer than supported {supported}; refusing to modify"
            ),
            MemError::Incompatible(s) => write!(f, "incompatible store: {s}"),
            MemError::Conflict {
                entity,
                id,
                expected,
                found,
            } => write!(
                f,
                "{entity} {id}: version conflict (expected {expected}, found {found:?})"
            ),
            MemError::NotFound { entity, id } => write!(f, "{entity} not found: {id}"),
            MemError::NotDelivered => write!(
                f,
                "turn was prepared but not marked delivered; delivery was not confirmed"
            ),
            MemError::AlreadyCompleted => write!(f, "turn already completed"),
            MemError::Cancelled => write!(f, "turn was cancelled"),
            MemError::Invalid(s) => write!(f, "invalid input: {s}"),
            MemError::Skipped(s) => write!(f, "not persisted: {s}"),
            MemError::Busy(s) => write!(f, "store busy: {s}"),
            MemError::Engine(s) => write!(f, "sqlite engine: {s}"),
            MemError::Verify(s) => write!(f, "verification failed: {s}"),
        }
    }
}

impl std::error::Error for MemError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MemError::Sqlite(e) => Some(e),
            MemError::Io(e) => Some(e),
            MemError::Json(e) => Some(e),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for MemError {
    fn from(e: rusqlite::Error) -> Self {
        MemError::Sqlite(e)
    }
}
impl From<std::io::Error> for MemError {
    fn from(e: std::io::Error) -> Self {
        MemError::Io(e)
    }
}
impl From<serde_json::Error> for MemError {
    fn from(e: serde_json::Error) -> Self {
        MemError::Json(e)
    }
}

pub type Result<T> = std::result::Result<T, MemError>;

pub fn is_busy(e: &MemError) -> bool {
    use rusqlite::ErrorCode;
    match e {
        MemError::Sqlite(rusqlite::Error::SqliteFailure(ff, _)) => {
            matches!(
                ff.code,
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked
            )
        }
        _ => false,
    }
}

pub fn retry_busy<T, F>(mut f: F, attempts: u32) -> Result<T>
where
    F: FnMut() -> Result<T>,
{
    let mut delay = 10u64;
    let mut last = None;
    for i in 0..attempts {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if is_busy(&e) && i + 1 < attempts => {
                last = Some(e);
                std::thread::sleep(std::time::Duration::from_millis(delay));
                delay = (delay * 2).min(250);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| MemError::Busy("retry budget exhausted".into())))
}
