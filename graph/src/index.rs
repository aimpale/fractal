//! SQLite projection store.
//!
//! A snapshot is inserted only after scanning, parsing and a second byte check
//! complete. `build_gen` is allocated before reading, so a later-starting builder
//! wins even if it finishes later; an older builder cannot overwrite an accepted
//! newer snapshot. The query path opens the database read-only.

use std::fs;
use std::path::{Path, PathBuf};
use std::io::{Read, Seek, SeekFrom, Write};
use std::time::{Duration, Instant, SystemTime};
use sha2::{Digest, Sha256};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use crate::model::{
    now_ms, Envelope, SnapshotData, SnapshotManifest, SnapshotView, INDEX_SCHEMA,
};

pub const DB_FILE: &str = "index.db";

#[derive(Debug)]
pub enum StoreError {
    NoIndex(String),
    Corrupt(String),
    SchemaMismatch(String),
    Io(String),
    Sql(String),
}

impl StoreError {
    pub fn code(&self) -> &'static str {
        match self {
            StoreError::NoIndex(_) => "NO_INDEX",
            StoreError::Corrupt(_) => "INDEX_CORRUPT",
            StoreError::SchemaMismatch(_) => "SCHEMA_MISMATCH",
            StoreError::Io(_) => "IO_ERROR",
            StoreError::Sql(_) => "DB_ERROR",
        }
    }

    pub fn message(&self) -> &str {
        match self {
            StoreError::NoIndex(m)
            | StoreError::Corrupt(m)
            | StoreError::SchemaMismatch(m)
            | StoreError::Io(m)
            | StoreError::Sql(m) => m,
        }
    }
}

pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join(DB_FILE)
}

pub fn ensure_data_dir(data_dir: &Path) -> Result<(), StoreError> {
    fs::create_dir_all(data_dir)
        .map_err(|e| StoreError::Io(format!("cannot create data directory: {e}")))
}

fn configure(conn: &Connection) -> Result<(), StoreError> {
    conn.busy_timeout(std::time::Duration::from_millis(5_000))
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    conn.pragma_update(None, "journal_mode", "WAL")
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    Ok(())
}

fn init_schema(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS meta (
            key TEXT PRIMARY KEY NOT NULL,
            value TEXT NOT NULL
         );
         CREATE TABLE IF NOT EXISTS snapshots (
            gen INTEGER PRIMARY KEY NOT NULL,
            build_gen INTEGER NOT NULL UNIQUE,
            snapshot_key TEXT NOT NULL,
            root_key TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL,
            manifest_json TEXT NOT NULL,
            data_json TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS snapshots_key ON snapshots(snapshot_key);",
    )
    .map_err(|e| StoreError::Sql(format!("cannot create schema: {e}")))?;
    let current: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key='schema'", [], |r| r.get(0))
        .optional()
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    match current.as_deref() {
        None => {
            conn.execute(
                "INSERT INTO meta(key,value) VALUES('schema',?1)",
                params![INDEX_SCHEMA.to_string()],
            )
            .map_err(|e| StoreError::Sql(e.to_string()))?;
            conn.execute(
                "INSERT OR IGNORE INTO meta(key,value) VALUES('next_build_gen','1')",
                [],
            )
            .map_err(|e| StoreError::Sql(e.to_string()))?;
        }
        Some(v) if v.parse::<u32>().ok() == Some(INDEX_SCHEMA) => {}
        Some(v) => {
            return Err(StoreError::SchemaMismatch(format!(
                "index schema {v} is not {INDEX_SCHEMA}"
            )));
        }
    }
    Ok(())
}

/// Inspect an existing database without asking SQLite to open the source.
/// Even SQLITE_OPEN_READ_ONLY may create/update a WAL shared-memory sidecar.
/// SQLite therefore inspects an owned, short-lived copy of the database and
/// WAL, never an immutable URI assertion about a potentially live source.
const PREFLIGHT_MAX_PAIR_BYTES: u64 = 256 * 1024 * 1024;
const PREFLIGHT_MAX_TIME: Duration = Duration::from_secs(10);

fn preflight(path: &Path, require_allocatable: bool) -> Result<SourcePair, StoreError> {
    let mut source = SourcePair::open(path, Instant::now())?;
    if source.empty() { return Ok(source); }
    with_checked_copy(&mut source, |conn, _| {
        if require_allocatable && read_next_build_gen(conn)? >= i64::MAX as u64 {
            return Err(StoreError::Corrupt("next_build_gen is exhausted; no original SQLite open".into()));
        }
        Ok(())
    })?;
    Ok(source)
}

fn with_checked_copy<T>(
    source: &mut SourcePair,
    reader: impl FnOnce(&Connection, &Path) -> Result<T, StoreError>,
) -> Result<T, StoreError> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("fgraph-preflight-");
    #[cfg(unix)] {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let scratch = builder.tempdir()
        .map_err(|error| StoreError::Io(format!("cannot create owned preflight copy: {error}")))?;
    let result = (|| {
        source.copy_to(scratch.path())?;
        source.verify()?;
        let conn = Connection::open_with_flags(
            scratch.path().join(DB_FILE), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ).map_err(|error| StoreError::Corrupt(format!("index preflight cannot read SQLite: {error}")))?;
        validate_schema(&conn)?;
        let value = reader(&conn, &scratch.path().join(DB_FILE))?;
        source.verify()?;
        Ok(value)
    })();
    // A cleanup failure is visible even if schema inspection also failed.
    let scratch_path = scratch.path().to_path_buf();
    scratch.close().map_err(|error| StoreError::Io(format!(
        "preflight copy cleanup pending at {}: {error}; inspection: {}", scratch_path.display(),
        result.as_ref().err().map(StoreError::message).unwrap_or("compatible")
    )))?;
    result
}

fn validate_schema(conn: &Connection) -> Result<(), StoreError> {
    let schema: Option<String> = conn.query_row(
        "SELECT value FROM meta WHERE key='schema'", [], |row| row.get(0),
    ).optional().map_err(|error| StoreError::Corrupt(format!("index metadata is unreadable: {error}")))?;
    match schema.as_deref() {
        Some(value) if value.parse::<u32>().ok() == Some(INDEX_SCHEMA) => {}
        Some(value) => return Err(StoreError::SchemaMismatch(format!("index schema {value} is not {INDEX_SCHEMA}"))),
        None => return Err(StoreError::Corrupt("index has no schema marker".into())),
    }
    let objects: Vec<(String, String)> = conn.prepare(
        "SELECT name,type FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%' AND type!='index' ORDER BY name",
    ).and_then(|mut statement| statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect()).map_err(|error| StoreError::Corrupt(format!("index schema is unreadable: {error}")))?;
    if objects != [("meta".to_string(), "table".to_string()), ("snapshots".to_string(), "table".to_string())] {
        return Err(StoreError::SchemaMismatch("index has foreign tables, views or triggers".into()));
    }
    // The declared columns, types, NOT NULL and PK positions are required;
    // column names alone do not attest the schema this writer may mutate.
    type ColumnSpec = (&'static str, &'static str, i64, i64);
    let meta: &[ColumnSpec] = &[("key", "TEXT", 1, 1), ("value", "TEXT", 1, 0)];
    let snapshots: &[ColumnSpec] = &[
        ("gen", "INTEGER", 1, 1), ("build_gen", "INTEGER", 1, 0),
        ("snapshot_key", "TEXT", 1, 0), ("root_key", "TEXT", 1, 0),
        ("created_at_ms", "INTEGER", 1, 0), ("manifest_json", "TEXT", 1, 0),
        ("data_json", "TEXT", 1, 0),
    ];
    for (table, expected) in [("meta", meta), ("snapshots", snapshots)] {
        let mut statement = conn.prepare(&format!("PRAGMA table_xinfo({table})"))
            .map_err(|error| StoreError::Corrupt(format!("index columns are unreadable: {error}")))?;
        let columns = statement.query_map([], |row| Ok((
            row.get::<_, String>(1)?, row.get::<_, String>(2)?.to_ascii_uppercase(),
            row.get::<_, i64>(3)?, row.get::<_, i64>(5)?, row.get::<_, i64>(6)?,
        ))).map_err(|error| StoreError::Corrupt(format!("index column metadata is unreadable: {error}")))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|error| StoreError::Corrupt(format!("index column metadata is damaged: {error}")))?;
        if columns.len() != expected.len() || columns.iter().zip(expected).any(|(column, spec)|
            column.0 != spec.0 || column.1 != spec.1 || column.2 != spec.2
                || column.3 != spec.3 || column.4 != 0) {
            return Err(StoreError::SchemaMismatch(format!("index {table} columns are incompatible")));
        }
    }
    let mut statement = conn.prepare(
        "SELECT name FROM pragma_index_list('snapshots') WHERE \"unique\"=1 AND partial=0",
    ).map_err(|error| StoreError::Corrupt(format!("index constraints are unreadable: {error}")))?;
    let names = statement.query_map([], |row| row.get::<_, String>(0))
        .map_err(|error| StoreError::Corrupt(format!("index constraints are unreadable: {error}")))?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|error| StoreError::Corrupt(format!("index constraints are damaged: {error}")))?;
    let mut unique_build = false;
    for name in names {
        let mut columns = conn.prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")
            .map_err(|error| StoreError::Corrupt(format!("index unique columns are unreadable: {error}")))?;
        let names = columns.query_map([name], |row| row.get::<_, Option<String>>(0))
            .map_err(|error| StoreError::Corrupt(format!("index unique columns are unreadable: {error}")))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|error| StoreError::Corrupt(format!("index unique columns are damaged: {error}")))?;
        unique_build |= names == [Some("build_gen".to_string())];
    }
    if !unique_build {
        return Err(StoreError::SchemaMismatch("index requires a nonpartial unique build_gen constraint".into()));
    }
    validate_generation_rows(conn)
}

fn read_next_build_gen(conn: &Connection) -> Result<u64, StoreError> {
    let next: String = conn.query_row(
        "SELECT value FROM meta WHERE key='next_build_gen'", [], |row| row.get(0),
    ).map_err(|error| StoreError::Corrupt(format!("index generation metadata is unreadable: {error}")))?;
    next.parse::<u64>().ok().filter(|value| *value > 0 && *value <= i64::MAX as u64)
        .ok_or_else(|| StoreError::Corrupt("invalid next_build_gen; generation was not reset".into()))
}

fn checked_snapshot_generations(generation: i64, build: i64) -> Result<(u64, u64), StoreError> {
    if generation <= 0 || build <= 0 || generation >= i64::MAX || build >= i64::MAX
        || generation > build {
        return Err(StoreError::Corrupt("invalid/saturated snapshot generation or build watermark".into()));
    }
    Ok((generation as u64, build as u64))
}

fn validate_generation_rows(conn: &Connection) -> Result<(), StoreError> {
    let next = read_next_build_gen(conn)?;
    let mut statement = conn.prepare("SELECT gen,build_gen FROM snapshots")
        .map_err(|error| StoreError::Corrupt(format!("snapshot generations are unreadable: {error}")))?;
    let mut rows = statement.query([])
        .map_err(|error| StoreError::Corrupt(format!("snapshot generations are unreadable: {error}")))?;
    while let Some(row) = rows.next()
        .map_err(|error| StoreError::Corrupt(format!("snapshot generations are damaged: {error}")))? {
        let generation = row.get::<_, i64>(0)
            .map_err(|error| StoreError::Corrupt(format!("snapshot generation is not an integer: {error}")))?;
        let build = row.get::<_, i64>(1)
            .map_err(|error| StoreError::Corrupt(format!("snapshot watermark is not an integer: {error}")))?;
        let (_, build) = checked_snapshot_generations(generation, build)?;
        if build >= next {
            return Err(StoreError::Corrupt("next_build_gen does not exceed the accepted watermark".into()));
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
struct FileStamp { identity: (u64, u64), bytes: u64, modified: SystemTime }

fn file_stamp(file: &fs::File) -> std::io::Result<FileStamp> {
    let meta = file.metadata()?;
    if !meta.is_file() { return Err(std::io::Error::other("index source is not a regular file")); }
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 { return Err(std::io::Error::other("hardlinked index source is unsupported")); }
        (meta.dev(), meta.ino())
    };
    #[cfg(windows)]
    let identity = windows_identity(file)?;
    #[cfg(not(any(unix, windows)))]
    let identity = return Err(std::io::Error::other("index file identity is unsupported on this platform"));
    Ok(FileStamp { identity, bytes: meta.len(), modified: meta.modified()? })
}

#[cfg(windows)]
fn windows_identity(file: &fs::File) -> std::io::Result<(u64,u64)> {
    use std::os::windows::io::AsRawHandle;
    // Same documented BY_HANDLE_FILE_INFORMATION ABI as scan/windows.rs.
    #[repr(C)] #[derive(Default)]
    struct Info { attributes:u32, times:[u32;6], volume:u32, size_high:u32, size_low:u32, links:u32, index_high:u32, index_low:u32 }
    #[link(name="kernel32")]
    unsafe extern "system" { fn GetFileInformationByHandle(handle:*mut std::ffi::c_void, info:*mut Info)->i32; }
    let mut info=Info::default();
    // SAFETY: file owns a live handle; Info has the documented 52-byte layout.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 { return Err(std::io::Error::last_os_error()); }
    if info.attributes & 0x410 != 0 || info.links != 1 { return Err(std::io::Error::other("reparse, directory or hardlinked index source is unsupported")); }
    Ok((info.volume as u64, ((info.index_high as u64)<<32) | info.index_low as u64))
}

struct SourceFile { path: PathBuf, file: fs::File, stamp: FileStamp, digest: Option<Vec<u8>> }

impl SourceFile {
    fn open(path: PathBuf) -> Result<Option<Self>, StoreError> {
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(StoreError::Io("symlink index source is unsupported".into())),
            Ok(_) => {},
            Err(error) if error.kind()==std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(StoreError::Io(format!("cannot inspect index source path: {error}"))),
        }
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind()==std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(StoreError::Io(format!("cannot open index source read-only: {error}"))),
        };
        let stamp=file_stamp(&file).map_err(|error|StoreError::Io(format!("cannot attest index source identity: {error}")))?;
        Ok(Some(Self { path, file, stamp, digest:None }))
    }

    fn read(&mut self, out: Option<&Path>, started: Instant) -> Result<Vec<u8>, StoreError> {
        let mut output=out.map(|path| fs::OpenOptions::new().write(true).create_new(true).open(path)).transpose()
            .map_err(|error|StoreError::Io(format!("cannot create preflight copy file: {error}")))?;
        self.file.seek(SeekFrom::Start(0)).map_err(|error|StoreError::Io(error.to_string()))?;
        let mut digest=Sha256::new(); let mut bytes=0u64; let mut chunk=[0u8;128*1024];
        loop {
            if started.elapsed()>PREFLIGHT_MAX_TIME { return Err(StoreError::Io("index preflight time budget exceeded".into())); }
            let read=self.file.read(&mut chunk).map_err(|error|StoreError::Io(error.to_string()))?;
            if read==0 { break; }
            bytes=bytes.saturating_add(read as u64);
            if bytes>self.stamp.bytes || bytes>PREFLIGHT_MAX_PAIR_BYTES { return Err(StoreError::Io("index grew during bounded preflight".into())); }
            digest.update(&chunk[..read]);
            if let Some(output)=output.as_mut() { output.write_all(&chunk[..read]).map_err(|error|StoreError::Io(error.to_string()))?; }
        }
        if bytes!=self.stamp.bytes { return Err(StoreError::Io("index size changed during preflight".into())); }
        Ok(digest.finalize().to_vec())
    }

    fn verify(&mut self, started: Instant) -> Result<(),StoreError> {
        let path_file=fs::File::open(&self.path).map_err(|error|StoreError::Io(format!("index source disappeared: {error}")))?;
        let same=file_stamp(&self.file).and_then(|held| Ok(held==self.stamp && file_stamp(&path_file)?==self.stamp))
            .map_err(|error|StoreError::Io(format!("index identity cannot be revalidated: {error}")))?;
        if !same { return Err(StoreError::Io("index identity/size changed during preflight".into())); }
        let actual=self.read(None,started)?;
        if self.digest.as_ref().is_some_and(|expected| expected!=&actual) { return Err(StoreError::Io("index bytes changed during preflight".into())); }
        let path_file=fs::File::open(&self.path).map_err(|error|StoreError::Io(format!("index source disappeared after validation: {error}")))?;
        if file_stamp(&self.file).and_then(|held|Ok(held!=self.stamp || file_stamp(&path_file)?!=self.stamp))
            .map_err(|error|StoreError::Io(format!("index identity cannot be verified after hashing: {error}")))? {
            return Err(StoreError::Io("index changed while its bytes were verified".into()));
        }
        Ok(())
    }
}

struct SourcePair { db: Option<SourceFile>, wal: Option<SourceFile>, db_path:PathBuf, wal_path: PathBuf, started:Instant }

impl SourcePair {
    fn open(path:&Path, started:Instant)->Result<Self,StoreError> {
        let db=SourceFile::open(path.to_path_buf())?;
        let wal_path=PathBuf::from(format!("{}-wal",path.display()));
        let wal=SourceFile::open(wal_path.clone())?;
        let bytes=db.as_ref().map_or(0,|f|f.stamp.bytes).saturating_add(wal.as_ref().map_or(0,|f|f.stamp.bytes));
        if bytes>PREFLIGHT_MAX_PAIR_BYTES { return Err(StoreError::Io("index preflight db+WAL exceeds 256 MiB budget".into())); }
        if db.as_ref().is_none_or(|f|f.stamp.bytes==0) && wal.is_some() { return Err(StoreError::Corrupt("index has WAL without a nonempty database".into())); }
        let journal=PathBuf::from(format!("{}-journal",path.display()));
        match fs::symlink_metadata(&journal) {
            Ok(_) => return Err(StoreError::Io("rollback journal requires separate recovery; no original SQLite open".into())),
            Err(error) if error.kind()==std::io::ErrorKind::NotFound => {},
            Err(error) => return Err(StoreError::Io(format!("cannot inspect index journal: {error}"))),
        }
        Ok(Self {db,wal,db_path:path.to_path_buf(),wal_path,started})
    }
    fn empty(&self)->bool { self.db.as_ref().is_none_or(|f|f.stamp.bytes==0) }
    fn copy_to(&mut self,dir:&Path)->Result<(),StoreError> {
        for (file,name) in [(&mut self.db,DB_FILE),(&mut self.wal,"index.db-wal")] {
            if let Some(file)=file { file.digest=Some(file.read(Some(&dir.join(name)),self.started)?); }
        }
        Ok(())
    }
    fn verify(&mut self)->Result<(),StoreError> {
        for file in [&mut self.db,&mut self.wal].into_iter().flatten() { file.verify(self.started)?; }
        for (absent,path) in [(self.db.is_none(),&self.db_path),(self.wal.is_none(),&self.wal_path)] {
            if absent { match fs::symlink_metadata(path) {
                Ok(_) => return Err(StoreError::Io("index db/WAL appeared during preflight".into())),
                Err(error) if error.kind()==std::io::ErrorKind::NotFound => {},
                Err(error) => return Err(StoreError::Io(format!("cannot verify absent index source: {error}"))),
            }}
        }
        // Observe both metadata stamps again after hashing the whole pair;
        // main may change while WAL is being read (for example a checkpoint).
        for file in [&self.db,&self.wal].into_iter().flatten() {
            let current=fs::File::open(&file.path).and_then(|handle|file_stamp(&handle))
                .map_err(|error|StoreError::Io(format!("cannot attest final index pair: {error}")))?;
            if current!=file.stamp { return Err(StoreError::Io("index pair changed during validation".into())); }
        }
        Ok(())
    }
}

pub fn open_rw(data_dir: &Path) -> Result<Connection, StoreError> {
    open_rw_checked(data_dir, false)
}

fn open_rw_checked(data_dir: &Path, require_allocatable: bool) -> Result<Connection, StoreError> {
    let path = db_path(data_dir);
    let mut checked = preflight(&path, require_allocatable)?;
    ensure_data_dir(data_dir)?;
    // Recheck immediately before the original SQLite open. Graph writers retain
    // their existing SQLite transactions. Concurrent hostile replacement/schema
    // rewrites are outside this cooperating local-store contract.
    checked.verify()?;
    let conn = Connection::open(&path)
        .map_err(|e| StoreError::Io(format!("cannot open {}: {e}", path.display())))?;
    configure(&conn)?;
    init_schema(&conn)?;
    Ok(conn)
}

/// Return a private query-only view, never a SQLite connection to the source.
/// Its in-memory lifetime belongs to the returned Connection; even disabling
/// query_only can change only that private view, not the original DB/WAL/SHM.
pub fn open_ro(data_dir: &Path) -> Result<Connection, StoreError> {
    let path = db_path(data_dir);
    if !path.exists() {
        return Err(StoreError::NoIndex(format!(
            "no index at {}",
            path.display()
        )));
    }
    let mut source = SourcePair::open(&path, Instant::now())?;
    if source.empty() { return Err(StoreError::Corrupt("index is empty".into())); }
    with_checked_copy(&mut source, |_, copied| private_reader(copied))
}

fn private_reader(copied: &Path) -> Result<Connection, StoreError> {
    let conn = Connection::open_in_memory()
        .map_err(|error| StoreError::Io(format!("cannot create private index reader: {error}")))?;
    conn.execute_batch("PRAGMA temp_store=MEMORY;")
        .map_err(|error| StoreError::Sql(error.to_string()))?;
    let page_size: i64 = conn.query_row("PRAGMA page_size", [], |row| row.get(0))
        .map_err(|error| StoreError::Sql(error.to_string()))?;
    if page_size <= 0 || page_size as u64 > PREFLIGHT_MAX_PAIR_BYTES {
        return Err(StoreError::Io("private index page size exceeds its budget".into()));
    }
    conn.pragma_update(None, "max_page_count", (PREFLIGHT_MAX_PAIR_BYTES / page_size as u64) as i64)
        .map_err(|error| StoreError::Sql(error.to_string()))?;
    // Reconstruct only our validated, declared tables in private memory. There
    // is no new persistent schema or writer to the original. No rusqlite hooks,
    // backup/serialize features or parked temporary directory are needed.
    init_schema(&conn)?;
    let copied = copied.to_str()
        .ok_or_else(|| StoreError::Io("preflight copy path is not UTF-8".into()))?;
    conn.execute("ATTACH DATABASE ?1 AS checked_source", [copied])
        .map_err(|error| StoreError::Sql(format!("cannot attach owned index copy: {error}")))?;
    conn.execute_batch(
        "DELETE FROM main.meta;
         INSERT INTO main.meta(key,value) SELECT key,value FROM checked_source.meta;
         INSERT INTO main.snapshots(gen,build_gen,snapshot_key,root_key,created_at_ms,manifest_json,data_json)
           SELECT gen,build_gen,snapshot_key,root_key,created_at_ms,manifest_json,data_json
           FROM checked_source.snapshots;
         DETACH DATABASE checked_source;",
    ).map_err(|error| StoreError::Sql(format!("cannot prepare bounded private index view: {error}")))?;
    validate_schema(&conn)?;
    conn.execute_batch("PRAGMA query_only=ON;")
        .map_err(|error| StoreError::Sql(error.to_string()))?;
    Ok(conn)
}

/// Allocate a monotonic scan generation before reading. This is the fence that
/// rejects a late writer whose scan started before the accepted one.
pub fn allocate_build_gen(data_dir: &Path) -> Result<u64, StoreError> {
    let mut conn = open_rw_checked(data_dir, true)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    validate_generation_rows(&tx)?;
    let snapshot_gen = read_next_build_gen(&tx)?;
    if snapshot_gen >= i64::MAX as u64 {
        return Err(StoreError::Corrupt("next_build_gen is exhausted; generation was not reset".into()));
    }
    let next = snapshot_gen + 1;
    tx.execute(
        "INSERT INTO meta(key,value) VALUES('next_build_gen',?1) \
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![next.to_string()],
    )
    .map_err(|e| StoreError::Sql(e.to_string()))?;
    tx.commit().map_err(|e| StoreError::Sql(e.to_string()))?;
    Ok(snapshot_gen)
}

#[derive(Clone, Debug)]
pub struct PublishOutcome {
    pub accepted: bool,
    pub superseded: bool,
    pub generation: u64,
    pub current_build_gen: u64,
    pub same_content: bool,
}

pub fn publish(
    data_dir: &Path,
    build_gen: u64,
    data: &SnapshotData,
) -> Result<PublishOutcome, StoreError> {
    if build_gen == 0 || build_gen >= i64::MAX as u64 {
        return Err(StoreError::Sql("build generation is outside the supported integer range".into()));
    }
    let mut conn = open_rw(data_dir)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    validate_generation_rows(&tx)?;
    let current: Option<(i64, i64, String)> = tx
        .query_row(
            "SELECT gen, build_gen, snapshot_key FROM snapshots ORDER BY gen DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| StoreError::Sql(e.to_string()))?;
    let (cur_gen, cur_build, cur_key) = match current {
        Some((generation, build, key)) => {
            let (generation, build) = checked_snapshot_generations(generation, build)?;
            (generation, build, key)
        }
        None => (0, 0, String::new()),
    };
    if cur_gen > 0 && cur_key == data.manifest.scope_digest {
        let accepted_build = cur_build.max(build_gen);
        tx.execute("UPDATE snapshots SET build_gen=?1 WHERE gen=?2", params![accepted_build as i64, cur_gen as i64])
            .map_err(|error| StoreError::Sql(error.to_string()))?;
        tx.execute(
            "UPDATE meta SET value=MAX(CAST(value AS INTEGER),?1) WHERE key='next_build_gen'",
            params![accepted_build.saturating_add(1) as i64],
        ).map_err(|error|StoreError::Sql(error.to_string()))?;
        tx.commit().map_err(|e| StoreError::Sql(e.to_string()))?;
        return Ok(PublishOutcome {
            accepted: true,
            superseded: false,
            generation: cur_gen,
            current_build_gen: accepted_build,
            same_content: true,
        });
    }
    if build_gen <= cur_build {
        tx.rollback().ok();
        return Ok(PublishOutcome {
            accepted: false,
            superseded: true,
            generation: cur_gen,
            current_build_gen: cur_build,
            same_content: false,
        });
    }
    let snapshot_gen = cur_gen.checked_add(1).filter(|value| *value < i64::MAX as u64)
        .ok_or_else(|| StoreError::Corrupt("content generation is exhausted; snapshot was not published".into()))?;
    let manifest_json = serde_json::to_string(&data.manifest)
        .map_err(|e| StoreError::Sql(format!("manifest serialization failed: {e}")))?;
    let data_json = serde_json::to_string(data)
        .map_err(|e| StoreError::Sql(format!("snapshot serialization failed: {e}")))?;
    tx.execute(
        "INSERT INTO snapshots(gen,build_gen,snapshot_key,root_key,created_at_ms,manifest_json,data_json) \
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![
            snapshot_gen as i64,
            build_gen as i64,
            data.manifest.scope_digest,
            data.manifest.root,
            data.manifest.created_at_ms as i64,
            manifest_json,
            data_json
        ],
    )
    .map_err(|e| StoreError::Sql(format!("cannot insert snapshot: {e}")))?;
    // Keep only the accepted generation; the projection is disposable and
    // retains only bounded facts/excerpts. Query freshness needs no older snapshot.
    tx.execute(
        "DELETE FROM snapshots WHERE gen < ?1",
        params![snapshot_gen as i64],
    )
    .map_err(|e| StoreError::Sql(e.to_string()))?;
    tx.execute(
        "INSERT INTO meta(key,value) VALUES('next_build_gen',?1) \
         ON CONFLICT(key) DO UPDATE SET value=MAX(CAST(meta.value AS INTEGER),CAST(excluded.value AS INTEGER))",
        params![(build_gen.saturating_add(1)).to_string()],
    )
    .map_err(|e| StoreError::Sql(e.to_string()))?;
    tx.commit().map_err(|e| StoreError::Sql(e.to_string()))?;
    // The projection is disposable; reclaim pages left by old generations.
    // Failure here does not invalidate the just-committed accepted snapshot.
    let _ = conn.execute_batch("VACUUM;");
    Ok(PublishOutcome {
        accepted: true,
        superseded: false,
        generation: snapshot_gen,
        current_build_gen: build_gen,
        same_content: false,
    })
}

#[derive(Clone, Debug)]
pub struct Latest {
    pub generation: u64,
    pub build_generation: u64,
    pub manifest: SnapshotManifest,
    pub data: SnapshotData,
    pub db_bytes: u64,
}

pub fn open_latest(data_dir: &Path) -> Result<Latest, StoreError> {
    let conn = open_ro(data_dir)?;
    let row: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT gen, build_gen, data_json FROM snapshots ORDER BY gen DESC LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| StoreError::Corrupt(format!("cannot query index: {e}")))?;
    let Some((snapshot_gen, build_gen, json)) = row else {
        return Err(StoreError::NoIndex("index has no published snapshot".to_string()));
    };
    let (snapshot_gen, build_gen) = checked_snapshot_generations(snapshot_gen, build_gen)?;
    let data: SnapshotData = serde_json::from_str(&json)
        .map_err(|e| StoreError::Corrupt(format!("snapshot JSON is damaged: {e}")))?;
    let db_bytes = fs::metadata(db_path(data_dir)).map(|m| m.len()).unwrap_or(0);
    Ok(Latest {
        generation: snapshot_gen,
        build_generation: build_gen,
        manifest: data.manifest.clone(),
        data,
        db_bytes,
    })
}

pub fn snapshot_view(
    latest: &Latest,
    status: &str,
    changed: crate::scan::ChangeSet,
    stale_reasons: Vec<String>,
    declared_scope: &str,
) -> SnapshotView {
    SnapshotView {
        schema: crate::model::SNAPSHOT_SCHEMA.to_string(),
        status: status.to_string(),
        generation: latest.generation,
        build_generation: latest.build_generation,
        root: latest.manifest.root.clone(),
        project_id: latest.manifest.project_id.clone(),
        policy_hash: latest.manifest.policy_hash.clone(),
        extractor: latest.manifest.extractor.clone(),
        index_schema: latest.manifest.index_schema,
        scope_digest: latest.manifest.scope_digest.clone(),
        files: latest.manifest.files.len(),
        created_at_ms: latest.manifest.created_at_ms,
        index_db_bytes: latest.db_bytes,
        changed_paths: changed.paths(),
        changed: crate::model::ChangedPaths {
            added: changed.added,
            removed: changed.removed,
            modified: changed.modified,
        },
        stale_reasons,
        declared_scope: declared_scope.to_string(),
    }
}

/// Attach an index failure to an envelope without losing the versioned shape.
pub fn envelope_store_error(env: &mut Envelope, err: &StoreError) {
    env.status = match err {
        StoreError::NoIndex(_) => "no_index",
        StoreError::SchemaMismatch(_) => "no_index",
        StoreError::Corrupt(_) => "partial",
        StoreError::Io(_) | StoreError::Sql(_) => "error",
    }
    .to_string();
    env.ok = matches!(
        err,
        StoreError::NoIndex(_) | StoreError::SchemaMismatch(_) | StoreError::Corrupt(_)
    );
    env.error = Some(crate::model::ErrorView {
        code: err.code().to_string(),
        message: err.message().to_string(),
        retryable: matches!(err, StoreError::Corrupt(_) | StoreError::Io(_)),
    });
}

pub fn now() -> u64 {
    now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Coverage, SnapshotManifest};

    fn sample(key: &str) -> SnapshotData {
        SnapshotData {
            manifest: SnapshotManifest {
                schema: "fgraph.snapshot.v1".into(),
                root: "c:/p".into(),
                project_id: "p".into(),
                policy_hash: "h".into(),
                extractor: "e".into(),
                index_schema: INDEX_SCHEMA,
                scope_digest: key.into(),
                created_at_ms: 1,
                ..Default::default()
            },
            coverage: Coverage::default(),
            ..Default::default()
        }
    }

    #[test]
    fn late_builder_is_superseded_and_accepted_snapshot_survives() {
        let dir = tempfile::tempdir().unwrap();
        let a = allocate_build_gen(dir.path()).unwrap();
        let b = allocate_build_gen(dir.path()).unwrap();
        let pb = publish(dir.path(), b, &sample("new")).unwrap();
        assert!(pb.accepted);
        let pa = publish(dir.path(), a, &sample("old")).unwrap();
        assert!(!pa.accepted && pa.superseded);
        let latest = open_latest(dir.path()).unwrap();
        assert_eq!(latest.manifest.scope_digest, "new");
    }

    #[test]
    fn identical_snapshot_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let a = allocate_build_gen(dir.path()).unwrap();
        assert!(publish(dir.path(), a, &sample("same")).unwrap().accepted);
        let b = allocate_build_gen(dir.path()).unwrap();
        let out = publish(dir.path(), b, &sample("same")).unwrap();
        assert!(out.accepted && out.same_content);
        assert_eq!(open_latest(dir.path()).unwrap().generation, 1);
        assert_eq!(open_latest(dir.path()).unwrap().build_generation, b);
    }

    #[test]
    fn same_content_acceptance_fences_an_older_different_builder() {
        let dir = tempfile::tempdir().unwrap();
        let initial = allocate_build_gen(dir.path()).unwrap();
        publish(dir.path(), initial, &sample("same")).unwrap();
        let older = allocate_build_gen(dir.path()).unwrap();
        let newest = allocate_build_gen(dir.path()).unwrap();
        let warm = publish(dir.path(), newest, &sample("same")).unwrap();
        assert_eq!(warm.generation, 1);
        assert_eq!(warm.current_build_gen, newest);
        let late = publish(dir.path(), older, &sample("older-different")).unwrap();
        assert!(!late.accepted && late.superseded);
        assert_eq!(open_latest(dir.path()).unwrap().manifest.scope_digest, "same");
    }

    #[test]
    fn lagging_publication_does_not_reissue_an_already_allocated_generation() {
        let dir = tempfile::tempdir().unwrap();
        let first = allocate_build_gen(dir.path()).unwrap();
        let pending = allocate_build_gen(dir.path()).unwrap();
        publish(dir.path(), first, &sample("first")).unwrap();
        assert!(allocate_build_gen(dir.path()).unwrap() > pending);
    }

    #[test]
    fn corrupt_generation_is_not_silently_reset_to_one() {
        let dir = tempfile::tempdir().unwrap();
        allocate_build_gen(dir.path()).unwrap();
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute("UPDATE meta SET value='broken' WHERE key='next_build_gen'", []).unwrap();
        drop(conn);
        assert!(matches!(allocate_build_gen(dir.path()),Err(StoreError::Corrupt(_))));
        let conn = Connection::open(db_path(dir.path())).unwrap();
        assert_eq!(conn.query_row("SELECT value FROM meta WHERE key='next_build_gen'",[],|row|row.get::<_,String>(0)).unwrap(),"broken");
    }

    fn directory_bytes(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<_> = fs::read_dir(dir).unwrap().map(|entry| {
            let entry = entry.unwrap();
            (entry.file_name().to_string_lossy().into_owned(), fs::read(entry.path()).unwrap())
        }).collect();
        files.sort_by(|a,b|a.0.cmp(&b.0));
        files
    }

    fn assert_rejected_unchanged(dir: &Path) {
        let before = directory_bytes(dir);
        assert!(allocate_build_gen(dir).is_err());
        assert_eq!(directory_bytes(dir), before, "writer preflight changed source bytes/sidecars");
        assert!(publish(dir, 1, &sample("must-not-publish")).is_err());
        assert_eq!(directory_bytes(dir), before, "publication changed rejected source bytes/sidecars");
        assert!(open_latest(dir).is_err());
        assert_eq!(directory_bytes(dir), before, "reader preflight changed source bytes/sidecars");
    }

    #[test]
    fn invalid_snapshot_markers_are_rejected_without_original_writes() {
        for column in ["gen", "build_gen"] {
            for value in [-1, 0, i64::MAX] {
                let dir = tempfile::tempdir().unwrap();
                let generation = allocate_build_gen(dir.path()).unwrap();
                publish(dir.path(), generation, &sample("valid-before-corruption")).unwrap();
                let conn = Connection::open(db_path(dir.path())).unwrap();
                conn.execute(&format!("UPDATE snapshots SET {column}=?1"), [value]).unwrap();
                drop(conn);
                assert_rejected_unchanged(dir.path());
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let generation = allocate_build_gen(dir.path()).unwrap();
        publish(dir.path(), generation, &sample("valid-before-corruption")).unwrap();
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute("UPDATE snapshots SET build_gen='not-an-integer'", []).unwrap();
        drop(conn);
        assert_rejected_unchanged(dir.path());
    }

    #[test]
    fn exhausted_allocator_preserves_the_last_supported_publication() {
        let dir = tempfile::tempdir().unwrap();
        let first = allocate_build_gen(dir.path()).unwrap();
        publish(dir.path(), first, &sample("first")).unwrap();
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute("UPDATE meta SET value=?1 WHERE key='next_build_gen'", [(i64::MAX - 1).to_string()]).unwrap();
        drop(conn);
        let last = allocate_build_gen(dir.path()).unwrap();
        assert_eq!(last, (i64::MAX - 1) as u64);
        publish(dir.path(), last, &sample("last-supported")).unwrap();
        let before = directory_bytes(dir.path());
        assert!(matches!(allocate_build_gen(dir.path()), Err(StoreError::Corrupt(_))));
        assert_eq!(directory_bytes(dir.path()), before);
        let current = open_latest(dir.path()).unwrap();
        assert_eq!(current.build_generation, last);
        assert_eq!(current.manifest.scope_digest, "last-supported");
        assert_eq!(directory_bytes(dir.path()), before);
    }

    #[test]
    fn counter_behind_the_accepted_watermark_is_not_reset_or_reissued() {
        let dir = tempfile::tempdir().unwrap();
        let first = allocate_build_gen(dir.path()).unwrap();
        publish(dir.path(), first, &sample("first")).unwrap();
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute("UPDATE meta SET value='1' WHERE key='next_build_gen'", []).unwrap();
        drop(conn);
        assert_rejected_unchanged(dir.path());
    }

    #[test]
    fn declared_names_without_required_types_pk_notnull_or_unique_are_foreign() {
        let correct_meta = "CREATE TABLE meta(key TEXT PRIMARY KEY NOT NULL,value TEXT NOT NULL);";
        let correct_snapshots = "CREATE TABLE snapshots(
            gen INTEGER PRIMARY KEY NOT NULL,build_gen INTEGER NOT NULL UNIQUE,
            snapshot_key TEXT NOT NULL,root_key TEXT NOT NULL,created_at_ms INTEGER NOT NULL,
            manifest_json TEXT NOT NULL,data_json TEXT NOT NULL);";
        let cases = [
            ("CREATE TABLE meta(key TEXT NOT NULL,value TEXT NOT NULL);".to_string(), correct_snapshots.to_string()),
            ("CREATE TABLE meta(key TEXT PRIMARY KEY NOT NULL,value TEXT);".to_string(), correct_snapshots.to_string()),
            (correct_meta.to_string(), correct_snapshots.replace("gen INTEGER PRIMARY KEY NOT NULL,", "gen INTEGER NOT NULL,")),
            (correct_meta.to_string(), correct_snapshots.replace("build_gen INTEGER", "build_gen TEXT")),
            (correct_meta.to_string(), correct_snapshots.replace("data_json TEXT NOT NULL", "data_json TEXT")),
            (correct_meta.to_string(), correct_snapshots.replace(" NOT NULL UNIQUE", " NOT NULL")),
            (correct_meta.to_string(), format!("{} CREATE UNIQUE INDEX partial_build ON snapshots(build_gen) WHERE build_gen>0;",
                correct_snapshots.replace(" NOT NULL UNIQUE", " NOT NULL"))),
        ];
        for (meta, snapshots) in cases {
            let dir = tempfile::tempdir().unwrap();
            let conn = Connection::open(db_path(dir.path())).unwrap();
            conn.execute_batch(&format!("{meta} {snapshots}
                INSERT INTO meta VALUES('schema','{INDEX_SCHEMA}');
                INSERT INTO meta VALUES('next_build_gen','1');")).unwrap();
            drop(conn);
            assert_rejected_unchanged(dir.path());
        }
    }

    #[test]
    fn valid_reader_keeps_original_bytes_and_sidecars_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let first = allocate_build_gen(dir.path()).unwrap();
        publish(dir.path(), first, &sample("reader-view")).unwrap();
        let before = directory_bytes(dir.path());
        let reader = open_ro(dir.path()).unwrap();
        assert_eq!(reader.query_row("SELECT snapshot_key FROM snapshots", [], |row|row.get::<_,String>(0)).unwrap(), "reader-view");
        assert!(reader.execute("DELETE FROM snapshots", []).is_err());
        assert_eq!(directory_bytes(dir.path()), before);
        // The public Connection owns only its private memory. Even an operator
        // disabling query_only cannot change the source via main.
        reader.execute_batch("PRAGMA query_only=OFF; DELETE FROM snapshots;").unwrap();
        assert_eq!(directory_bytes(dir.path()), before);
        drop(reader);
        assert_eq!(open_latest(dir.path()).unwrap().manifest.scope_digest, "reader-view");
        assert_eq!(directory_bytes(dir.path()), before);
    }

    #[test]
    fn valid_live_wal_reader_does_not_use_original_shm() {
        let dir = tempfile::tempdir().unwrap();
        let first = allocate_build_gen(dir.path()).unwrap();
        publish(dir.path(), first, &sample("live-wal")).unwrap();
        let writer = Connection::open(db_path(dir.path())).unwrap();
        writer.execute("UPDATE meta SET value='9' WHERE key='next_build_gen'", []).unwrap();
        let before = directory_bytes(dir.path());
        assert!(dir.path().join("index.db-wal").exists());
        assert!(dir.path().join("index.db-shm").exists());
        let reader = open_ro(dir.path()).unwrap();
        assert_eq!(reader.query_row("SELECT value FROM meta WHERE key='next_build_gen'", [], |row|row.get::<_,String>(0)).unwrap(), "9");
        assert_eq!(directory_bytes(dir.path()), before);
        drop(reader);
        assert_eq!(directory_bytes(dir.path()), before);
        drop(writer);
    }

    #[test]
    fn foreign_future_and_corrupt_sources_are_rejected_before_original_sqlite_open() {
        let foreign = tempfile::tempdir().unwrap();
        let conn = Connection::open(db_path(foreign.path())).unwrap();
        conn.execute_batch("CREATE TABLE unrelated(payload TEXT); INSERT INTO unrelated VALUES('retain');").unwrap();
        drop(conn);
        assert_rejected_unchanged(foreign.path());

        let future = tempfile::tempdir().unwrap();
        let conn = Connection::open(db_path(future.path())).unwrap();
        conn.execute_batch("CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT); INSERT INTO meta VALUES('schema','999');").unwrap();
        drop(conn);
        assert_rejected_unchanged(future.path());

        let corrupt = tempfile::tempdir().unwrap();
        fs::write(db_path(corrupt.path()), b"not a SQLite database; retain exactly").unwrap();
        assert_rejected_unchanged(corrupt.path());
    }

    #[test]
    fn future_marker_in_live_wal_does_not_touch_original_wal_or_shm() {
        let dir = tempfile::tempdir().unwrap();
        allocate_build_gen(dir.path()).unwrap();
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute("UPDATE meta SET value='999' WHERE key='schema'", []).unwrap();
        assert!(dir.path().join("index.db-wal").exists());
        assert!(dir.path().join("index.db-shm").exists());
        // The current marker is in WAL, so copying only main would incorrectly
        // allow mutation. Hold the source connection across both rejections.
        assert_rejected_unchanged(dir.path());
        drop(conn);
    }

    #[test]
    fn current_marker_with_foreign_shape_is_not_repaired_in_place() {
        let dir = tempfile::tempdir().unwrap();
        allocate_build_gen(dir.path()).unwrap();
        let conn = Connection::open(db_path(dir.path())).unwrap();
        conn.execute_batch("DROP TABLE snapshots; CREATE TABLE snapshots(foreign_payload TEXT);").unwrap();
        drop(conn);
        assert_rejected_unchanged(dir.path());
    }

    #[test]
    fn changed_or_newly_appeared_source_is_rejected_by_final_validation() {
        let dir = tempfile::tempdir().unwrap();
        let path = db_path(dir.path());
        let mut missing = SourcePair::open(&path, Instant::now()).unwrap();
        fs::write(&path, b"foreign appeared after initial check").unwrap();
        assert!(missing.verify().is_err());
        let mut existing = SourcePair::open(&path, Instant::now()).unwrap();
        let copy = tempfile::tempdir().unwrap();
        existing.copy_to(copy.path()).unwrap();
        fs::write(&path, b"foreign changed after preflight copy").unwrap();
        assert!(existing.verify().is_err());
    }

    #[test]
    fn oversized_preflight_is_bounded_without_copying_or_mutating_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = db_path(dir.path());
        fs::File::create(&path).unwrap().set_len(PREFLIGHT_MAX_PAIR_BYTES + 1).unwrap();
        assert!(allocate_build_gen(dir.path()).is_err());
        assert_eq!(fs::metadata(path).unwrap().len(), PREFLIGHT_MAX_PAIR_BYTES + 1);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn missing_index_is_explicit() {
        let dir = tempfile::tempdir().unwrap();
        match open_latest(dir.path()) {
            Err(StoreError::NoIndex(_)) => {}
            other => panic!("expected NO_INDEX, got {other:?}"),
        }
    }
}
