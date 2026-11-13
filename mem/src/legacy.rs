use crate::error::Result;
use crate::model::LegacyInspection;
use crate::{clean_text, now_ms};
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;

/// Read-only inspection of an explicitly named foreign database. There is no
/// assigned legacy source in this task, so this never imports or migrates. It
/// reports what it found and refuses unknown shapes before any write could occur.
pub fn inspect_legacy(path: &Path) -> Result<LegacyInspection> {
    let mut source = crate::source_copy::SourcePair::open(path, std::time::Instant::now())?;
    if source.empty() {
        return Ok(LegacyInspection { path: path.to_string_lossy().to_string(),
            decision: "refuse".into(), note: "input is absent or empty".into(), ..Default::default() });
    }
    source.inspect(false, |conn, _| inspect_connection(conn, path))
}

fn inspect_connection(conn: &Connection, path: &Path) -> Result<LegacyInspection> {
    let mut out = LegacyInspection {
        path: path.to_string_lossy().to_string(),
        decision: "refuse".into(),
        ..Default::default()
    };
    out.readable = true;
    out.user_version = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let mut stmt = conn.prepare(
        "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' \
         AND name NOT LIKE '%_fts_%' ORDER BY name",
    )?;
    out.tables = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let recognized = out.tables.iter().any(|t| {
        t == "atoms"
            || t == "episodes"
            || t == "mem_versions"
            || t == "mem_keys"
            || (t == "memories" && out.user_version <= 1)
    });
    out.recognized = recognized;
    out.decision = if recognized {
        "refuse-no-assigned-source".into()
    } else {
        "refuse-unrecognized-schema".into()
    };
    let key_col = conn
        .query_row(
            "SELECT count(*) FROM pragma_table_info('atoms') WHERE name IN ('owner','trust','score')",
            [],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(0);
    out.note = format!(
        "read-only inspection; user_version={}; tables={}; legacy owner/trust/score columns={}. \
         No rows were imported. A future importer must have a named source, preserve the old file, \
         use stable source identities and an idempotent cursor, and report skipped/unknown; it must \
         not lift owner/trust or counters from a column name.",
        out.user_version,
        out.tables.join(","),
        key_col
    );
    let _ = clean_text(&out.note, 1000);
    let _ = now_ms();
    Ok(out)
}

pub fn refuse_if_unknown(inspection: &LegacyInspection) -> Result<()> {
    if inspection.readable && inspection.recognized {
        Err(crate::MemError::Incompatible(
            "legacy import has no assigned source in this task; inspection only".into(),
        ))
    } else {
        Err(crate::MemError::Incompatible(format!(
            "unknown legacy schema: {}",
            inspection.path
        )))
    }
}
