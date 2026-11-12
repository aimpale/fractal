//! Projection build: scan raw bytes, parse selected files, verify the scan, then
//! publish one accepted snapshot. No project source or Git metadata is written.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::extract;
use crate::index::{self, StoreError};
use crate::model::{
    count_lines, now_ms, Coverage, ExtCount, FileDigest, FileKind, GeneratedFact, Loc, MacroSummary,
    ParseState, SnapshotData, SnapshotManifest, SnapshotView, EXTRACTOR_ID, INDEX_SCHEMA,
    SNAPSHOT_SCHEMA,
};
use crate::policy::Policy;
use crate::scan::{self, ChangeSet, ScanOptions, ScannedFile};

#[cfg(test)]
thread_local! {
    static CONFIRM_TOUCH: std::cell::RefCell<Option<std::path::PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Test seam: replace this file after the reuse candidate is hashed and before
/// the confirming scan. One-shot, so a later build on the same thread is clean.
#[cfg(test)]
fn confirm_before_reuse() {
    CONFIRM_TOUCH.with(|slot| {
        if let Some(path) = slot.borrow_mut().take() {
            let _ = std::fs::write(&path, b"// touched during confirm\n");
        }
    });
}

#[cfg(not(test))]
fn confirm_before_reuse() {}

#[derive(Debug)]
pub enum BuildError {
    Scan(String),
    Store(StoreError),
    Changed(ChangeSet),
    Aborted,
}

impl From<StoreError> for BuildError {
    fn from(value: StoreError) -> Self {
        BuildError::Store(value)
    }
}

#[derive(Debug)]
pub struct BuildReport {
    pub accepted: bool,
    pub superseded: bool,
    pub same_content: bool,
    pub generation: u64,
    pub build_generation: u64,
    pub snapshot: SnapshotView,
    pub data: SnapshotData,
}

pub fn build(
    root: &Path,
    policy: &Policy,
    data_dir: &Path,
    abort_before_publish: bool,
) -> Result<BuildReport, BuildError> {
    policy.check_root(root).map_err(BuildError::Scan)?;
    if crate::policy::protected_namespace(data_dir) {
        return Err(BuildError::Scan("data path is in a protected namespace".into()));
    }
    let actual = scan::canonicalize_nearest(data_dir)
        .map_err(|error| BuildError::Scan(format!("data location cannot be verified: {error}")))?;
    let key = scan::path_key(&actual);
    let root_key = scan::path_key(root);
    if crate::policy::protected_namespace(&actual) || key == root_key || key.starts_with(&(root_key + "/")) {
        return Err(BuildError::Scan("projection data must be outside source and protected namespaces".into()));
    }
    let build_gen = index::allocate_build_gen(data_dir)?;
    let scope_text = scan::declared_scope(root, policy);
    let first = scan::scan(
        root,
        policy,
        &ScanOptions {
            keep_bytes: true,
            ..Default::default()
        },
    )
    .map_err(|e| BuildError::Scan(format!("scan failed: {e}")))?;

    // If the accepted projection was built from exactly these raw bytes,
    // policy and extractor, reuse it. This skips parsing and the second scan;
    // it does not skip the byte hash that decides freshness.
    let current_digest = scan::scope_digest(
        &scan::path_key(root),
        &policy.hash,
        &first.files,
        &first.extra_inputs,
    );
    if !abort_before_publish {
        if let Ok(latest) = index::open_latest(data_dir) {
            if latest.manifest.scope_digest == current_digest
                && latest.manifest.extractor == EXTRACTOR_ID
                && latest.manifest.index_schema == INDEX_SCHEMA
                && latest.manifest.policy_hash == policy.hash
                && scan::path_key(Path::new(&latest.manifest.root)) == scan::path_key(root)
            {
                // Same bytes on the first pass are not yet FRESH: a writer can
                // change a file after it was hashed. Confirm with a second pass
                // before reusing the accepted snapshot.
                confirm_before_reuse();
                let second = scan::scan(
                    root,
                    policy,
                    &ScanOptions {
                        keep_bytes: false,
                        ..Default::default()
                    },
                )
                .map_err(|e| BuildError::Scan(format!("verification scan failed: {e}")))?;
                let changed = scan::compare_scans(&first, &second);
                if !changed.is_empty() {
                    return Err(BuildError::Changed(changed));
                }
                // A confirmed reuse is also a successful newer build. Advance
                // its fence so an older pending builder cannot publish over it.
                let published = index::publish(data_dir, build_gen, &latest.data)?;
                let mut latest = latest;
                latest.generation = published.generation;
                latest.build_generation = published.current_build_gen;
                let view = index::snapshot_view(
                    &latest,
                    if published.accepted { "FRESH" } else { "STALE" },
                    ChangeSet::default(),
                    Vec::new(),
                    &scope_text,
                );
                return Ok(BuildReport {
                    accepted: published.accepted,
                    superseded: published.superseded,
                    same_content: published.same_content,
                    generation: latest.generation,
                    build_generation: latest.build_generation,
                    snapshot: view,
                    data: latest.data,
                });
            }
        }
    }

    let mut facts = Vec::new();
    let mut packages = Vec::new();
    for file in &first.files {
        let bytes = file.content.as_deref().unwrap_or(&[]);
        let mut file_facts = extract::extract_file(&file.rel, bytes);
        file_facts.kind = file.kind;
        if file.kind == FileKind::Toml {
            if let Some(pkg) = extract::manifest::parse_package(&file.rel, &String::from_utf8_lossy(bytes)) {
                packages.push(pkg);
            }
        }
        facts.push(file_facts);
    }
    packages.sort_by(|a, b| a.manifest.cmp(&b.manifest));
    facts.sort_by(|a, b| scan::rel_key(&a.rel).cmp(&scan::rel_key(&b.rel)));

    // A second pass over the exact declared scope catches a write during the
    // first pass, including a file that changed while it was being parsed.
    let second = scan::scan(
        root,
        policy,
        &ScanOptions {
            keep_bytes: false,
            ..Default::default()
        },
    )
    .map_err(|e| BuildError::Scan(format!("verification scan failed: {e}")))?;
    let changed = scan::compare_scans(&first, &second);
    if !changed.is_empty() {
        return Err(BuildError::Changed(changed));
    }
    if abort_before_publish {
        return Err(BuildError::Aborted);
    }

    let mut manifest = scan::manifest_from_scan(
        root,
        policy,
        &first,
        &scan::project_id(root),
        now_ms(),
    );
    // Refine parse states from the actual extractor results.
    let mut by_rel: BTreeMap<String, ParseState> = BTreeMap::new();
    for fact in &facts {
        by_rel.insert(scan::rel_key(&fact.rel), fact.parse);
    }
    for digest in &mut manifest.files {
        if let Some(state) = by_rel.get(&scan::rel_key(&digest.rel)) {
            digest.parse = *state;
        }
    }
    let mut coverage = scan::coverage_from_scan(&first, &scope_text);
    coverage.files_indexed = facts.len();
    coverage.files_parsed = facts
        .iter()
        .filter(|f| f.parse != ParseState::Unsupported && f.parse != ParseState::NotParsed)
        .count();
    coverage.generated = facts
        .iter()
        .flat_map(|f| {
            f.generated.iter().map(|g| Loc::at(f.rel.clone(), g.line))
        })
        .take(200)
        .collect();
    // A declared build script is a generated-input limitation even if the
    // extractor did not find an OUT_DIR literal in it. We do not execute it.
    for pkg in &packages {
        if let Some(build) = &pkg.build_rs {
            if first
                .files
                .iter()
                .any(|f| scan::rel_key(&f.rel) == scan::rel_key(build))
            {
                let loc = Loc::at(build.clone(), 1);
                if !coverage.generated.contains(&loc) {
                    coverage.generated.push(loc);
                }
            }
        }
    }
    coverage.generated.sort_by(|a, b| a.path.cmp(&b.path).then_with(|| a.line.cmp(&b.line)));
    coverage.generated.dedup();
    let generated_scope: Vec<String> = facts
        .iter()
        .filter(|f| !f.generated.is_empty())
        .map(|f| f.rel.clone())
        .collect();
    manifest.generated_scope = generated_scope.clone();
    coverage.partial_files = facts
        .iter()
        .filter(|f| f.parse == ParseState::Partial)
        .map(|f| Loc::file(f.rel.clone()))
        .take(100)
        .collect();
    coverage.external_macros = external_macros(&facts);
    coverage.notes.push(format!(
        "declared scope covers {} selected files; generated/excluded inputs are not represented",
        manifest.files.len()
    ));
    coverage.notes.push(
        "FRESH means the declared raw-byte scope and policy match; it does not mean semantic completeness"
            .to_string(),
    );
    coverage.notes.push(
        "unsupported languages and unresolved syntax are reported separately; they are not absence of dependency"
            .to_string(),
    );
    if !coverage.partial_files.is_empty() {
        coverage.notes.push(format!(
            "{} file(s) parsed with ERROR nodes; their edges are partial",
            coverage.partial_files.len()
        ));
    }
    manifest.generated_scope = generated_scope;
    let data = SnapshotData {
        manifest: manifest.clone(),
        facts,
        packages,
        coverage: coverage.clone(),
    };
    let published = index::publish(data_dir, build_gen, &data)?;
    let latest = index::Latest {
        generation: published.generation,
        build_generation: published.current_build_gen,
        manifest: manifest.clone(),
        data: data.clone(),
        db_bytes: std::fs::metadata(index::db_path(data_dir))
            .map(|m| m.len())
            .unwrap_or(0),
    };
    let view = index::snapshot_view(
        &latest,
        if published.accepted { "FRESH" } else { "STALE" },
        ChangeSet::default(),
        Vec::new(),
        &scope_text,
    );
    Ok(BuildReport {
        accepted: published.accepted,
        superseded: published.superseded,
        same_content: published.same_content,
        generation: published.generation,
        build_generation: published.current_build_gen,
        snapshot: view,
        data,
    })
}

fn external_macros(facts: &[crate::model::FileFacts]) -> Vec<MacroSummary> {
    let known: BTreeSet<String> = facts
        .iter()
        .flat_map(|f| f.macro_defs.iter().map(|m| m.name.clone()))
        .collect();
    let mut map: BTreeMap<String, (usize, BTreeSet<String>)> = BTreeMap::new();
    for f in facts {
        for call in &f.macro_calls {
            if known.contains(&call.name) {
                continue;
            }
            if matches!(
                call.name.as_str(),
                "println"
                    | "print"
                    | "eprintln"
                    | "format"
                    | "vec"
                    | "assert"
                    | "assert_eq"
                    | "assert_ne"
                    | "debug_assert"
                    | "debug_assert_eq"
                    | "debug_assert_ne"
                    | "write"
                    | "writeln"
                    | "panic"
                    | "unreachable"
                    | "todo"
                    | "unimplemented"
                    | "matches"
                    | "cfg"
                    | "include"
                    | "include_modules"
                    | "concat"
                    | "env"
                    | "stringify"
                    | "file"
                    | "line"
                    | "column"
                    | "module_path"
                    | "option_env"
            ) {
                continue;
            }
            let entry = map.entry(call.name.clone()).or_default();
            entry.0 += 1;
            entry.1.insert(scan::rel_key(&f.rel));
        }
    }
    let mut out: Vec<MacroSummary> = map
        .into_iter()
        .map(|(name, (count, files))| MacroSummary {
            name,
            count,
            files: files.len(),
        })
        .collect();
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    out.truncate(50);
    out
}

/// Build the coverage object for a successful index response, preserving the
/// exact file/digest scope used by the accepted snapshot.
pub fn coverage_for(latest: &index::Latest) -> Coverage {
    latest.data.coverage.clone()
}

/// Recompute only the current declared byte scope. Used by `status`/`impact`
/// before any answer is served.
pub fn current_scan(root: &Path, policy: &Policy) -> Result<crate::scan::ScanOutcome, String> {
    scan::scan(root, policy, &ScanOptions::default()).map_err(|e| e.to_string())
}

pub fn snapshot_manifest_from(
    root: &Path,
    policy: &Policy,
    outcome: &crate::scan::ScanOutcome,
) -> SnapshotManifest {
    let mut manifest =
        scan::manifest_from_scan(root, policy, outcome, &scan::project_id(root), now_ms());
    for digest in &mut manifest.files {
        digest.parse = ParseState::NotParsed;
    }
    manifest
}

pub fn file_digests(outcome: &crate::scan::ScanOutcome) -> Vec<FileDigest> {
    outcome
        .files
        .iter()
        .map(|f| FileDigest {
            rel: f.rel.clone(),
            kind: f.kind,
            bytes: f.bytes,
            sha256: f.sha256.clone(),
            line_count: f.line_count,
            parse: ParseState::NotParsed,
        })
        .collect()
}

pub fn empty_coverage(declared: &str) -> Coverage {
    Coverage {
        declared_scope: declared.to_string(),
        semantic_completeness: false,
        ..Default::default()
    }
}

pub fn generated_loc(f: &GeneratedFact, rel: &str) -> Loc {
    Loc::at(rel.to_string(), f.line)
}

pub fn unsupported_counts(files: &[ScannedFile]) -> Vec<ExtCount> {
    let mut map: BTreeMap<String, usize> = BTreeMap::new();
    for f in files {
        let ext = f
            .rel
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "rs" | "slint" | "md" | "markdown" | "toml"
        ) {
            *map.entry(ext).or_insert(0) += 1;
        }
    }
    map.into_iter()
        .map(|(ext, count)| ExtCount { ext, count })
        .collect()
}

pub fn line_count(bytes: &[u8]) -> u32 {
    count_lines(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index;
    use crate::policy::Policy;
    use std::fs;

    #[test]
    fn reuse_is_not_fresh_when_bytes_change_before_the_confirming_scan() {
        let root = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("src")).unwrap();
        let file = root.path().join("src/lib.rs");
        fs::write(&file, "pub fn a() {}\n").unwrap();
        fs::write(
            root.path().join("Cargo.toml"),
            "[package]\nname = \"t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let policy = Policy::for_root(root.path());
        let first = build(root.path(), &policy, data.path(), false).unwrap();
        assert!(first.accepted);
        let digest = first.snapshot.scope_digest.clone();
        CONFIRM_TOUCH.with(|slot| *slot.borrow_mut() = Some(file.clone()));
        match build(root.path(), &policy, data.path(), false) {
            Err(BuildError::Changed(change)) => {
                assert!(change.modified.iter().any(|p| p.ends_with("lib.rs")));
            }
            other => panic!("expected SNAPSHOT_CHANGED, got {other:?}"),
        }
        let latest = index::open_latest(data.path()).unwrap();
        assert_eq!(latest.generation, first.generation);
        assert_eq!(latest.manifest.scope_digest, digest);
        assert!(fs::read_to_string(&file).unwrap().contains("touched"));
    }
}

pub fn core_ids() -> (&'static str, u32, &'static str) {
    (SNAPSHOT_SCHEMA, INDEX_SCHEMA, EXTRACTOR_ID)
}
