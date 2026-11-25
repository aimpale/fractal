//! CLI-facing orchestration: authority, freshness, projection query, fallback,
//! and one versioned envelope for every outcome.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::build::{self, BuildError};
use crate::fallback;
use crate::index::{self, StoreError};
use crate::model::{
    now_ms, CheckView, ContractView, Coverage, Envelope, ErrorView, Loc, SnapshotView, TargetView,
    UnknownView,
};
use crate::policy::Policy;
use crate::resolve::{Project, TargetMatch};
use crate::scan::{self, ChangeSet, ScanOptions};

#[derive(Clone, Debug)]
pub struct CliOptions {
    pub command: String,
    pub root: PathBuf,
    pub data: PathBuf,
    pub policy: Option<PathBuf>,
    pub target: Option<String>,
    pub depth: usize,
    pub limit: usize,
    pub max_unknowns: usize,
    pub require_fresh: bool,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            command: "status".to_string(),
            root: PathBuf::from("."),
            data: PathBuf::from("graph-data"),
            policy: None,
            target: None,
            depth: 2,
            limit: 200,
            max_unknowns: 100,
            require_fresh: false,
        }
    }
}

struct Context {
    root: PathBuf,
    root_display: String,
    data: PathBuf,
    policy: Policy,
}

struct Freshness {
    status: &'static str,
    changed: ChangeSet,
    reasons: Vec<String>,
    current: Option<scan::ScanOutcome>,
    declared: String,
}

pub fn execute(options: &CliOptions) -> (Envelope, i32) {
    let ctx = match context(options) {
        Ok(c) => c,
        Err(env) => return (env, 2),
    };
    let mut env = match options.command.as_str() {
        "index" => run_index(&ctx),
        "status" => run_status(&ctx),
        "impact" => {
            let mut env = run_impact(&ctx, options);
            let requested = options.target.clone().unwrap_or_default();
            attach_fragment(&mut env, &ctx, &requested);
            env
        }
        other => {
            let mut env = Envelope::fail("unknown", "UNKNOWN_COMMAND", format!("unknown command {other:?}"));
            env.root = Some(ctx.root_display.clone());
            env.data = Some(ctx.data.to_string_lossy().to_string());
            env
        }
    };
    if options.require_fresh && env.snapshot.as_ref().map(|s| s.status.as_str()) != Some("FRESH") {
        env.ok = false;
        return (env, 2);
    }
    let code = env.exit_code();
    (env, code)
}

fn context(options: &CliOptions) -> Result<Context, Envelope> {
    let mut env = Envelope::new(&options.command);
    if crate::policy::protected_namespace(&options.root) || crate::policy::protected_namespace(&options.data) {
        return Err(Envelope::fail(&options.command, "DENIED", "source/data path is in a protected namespace"));
    }
    env.data = Some(options.data.to_string_lossy().to_string());
    let root = match scan::canonical_plain(&options.root) {
        Ok(r) => r,
        Err(e) => {
            let mut fail = Envelope::fail(
                &options.command,
                "ROOT_UNAVAILABLE",
                format!("selected root is not accessible: {e}"),
            );
            fail.data = env.data;
            return Err(fail);
        }
    };
    if !root.is_dir() {
        let mut fail = Envelope::fail(
            &options.command,
            "ROOT_UNAVAILABLE",
            "selected root is not a directory",
        );
        fail.root = Some(root.to_string_lossy().to_string());
        fail.data = env.data;
        return Err(fail);
    }
    let root_display = root.to_string_lossy().to_string();
    env.root = Some(root_display.clone());
    let data_abs = scan::absolute_lexical(&options.data);
    let data_actual = scan::canonicalize_nearest(&data_abs).unwrap_or(data_abs);
    if crate::policy::protected_namespace(&data_actual) {
        return Err(Envelope::fail(&options.command, "DENIED", "data path resolves into a protected namespace"));
    }
    if scan::is_inside(&data_actual, &root) {
        let mut fail = Envelope::fail(
            &options.command,
            "DATA_INSIDE_ROOT",
            "the index data directory must be outside the selected project root",
        );
        fail.root = Some(root_display);
        fail.data = Some(data_actual.to_string_lossy().to_string());
        return Err(fail);
    }
    let policy = match options.policy.as_ref() {
        Some(path) => match Policy::from_file(path, &root) {
            Ok(p) => p,
            Err(message) => {
                let mut fail = Envelope::fail(&options.command, "DENIED", message);
                fail.root = Some(root_display);
                fail.data = env.data;
                return Err(fail);
            }
        },
        None => Policy::for_root(&root),
    };
    if let Err(message) = policy.check_root(&root) {
        let mut fail = Envelope::fail(&options.command, "DENIED", message);
        fail.root = Some(root_display);
        fail.data = env.data;
        fail.coverage = build::empty_coverage("selected root was not enumerated");
        fail.notes.push(
            "policy was checked before any directory entry, source or metadata was read"
                .to_string(),
        );
        return Err(fail);
    }
    Ok(Context {
        root,
        root_display,
        data: data_actual,
        policy,
    })
}

fn run_index(ctx: &Context) -> Envelope {
    let mut env = Envelope::new("index");
    env.root = Some(ctx.root_display.clone());
    env.data = Some(ctx.data.to_string_lossy().to_string());
    match build::build(&ctx.root, &ctx.policy, &ctx.data, false) {
        Ok(report) => {
            env.snapshot = Some(report.snapshot.clone());
            env.coverage = report.data.coverage.clone();
            env.status = if !report.accepted {
                "stale".to_string()
            } else if !report.data.coverage.partial_files.is_empty() {
                "partial".to_string()
            } else {
                "ok".to_string()
            };
            env.ok = report.accepted;
            if !report.accepted {
                env.error = Some(ErrorView {
                    code: "SUPERSEDED".to_string(),
                    message: "a later builder already published the accepted snapshot".to_string(),
                    retryable: false,
                });
            }
            if report.same_content {
                env.notes.push("identical byte scope already accepted; generation unchanged".to_string());
            } else if report.accepted {
                env.notes.push(format!(
                    "accepted snapshot generation {} (build generation {})",
                    report.generation, report.build_generation
                ));
            }
            if !report.data.coverage.partial_files.is_empty() {
                env.notes.push(format!(
                    "{} file(s) parsed partially; extracted edges are marked partial",
                    report.data.coverage.partial_files.len()
                ));
            }
            if env.snapshot.as_ref().map(|s| s.status.as_str()) == Some("FRESH") && !report.accepted {
                // A superseded publish did not become the accepted generation.
                if let Some(s) = env.snapshot.as_mut() {
                    s.status = "STALE".to_string();
                }
            }
            env
        }
        Err(BuildError::Changed(changed)) => {
            let mut env = Envelope::fail(
                "index",
                "SNAPSHOT_CHANGED",
                "files changed while the projection was being read; nothing was published",
            );
            env.root = Some(ctx.root_display.clone());
            env.data = Some(ctx.data.to_string_lossy().to_string());
            env.status = "aborted".to_string();
            env.notes.push(format!(
                "changed paths: {}",
                changed.paths().join(", ")
            ));
            env
        }
        Err(BuildError::Aborted) => {
            let mut env = Envelope::fail(
                "index",
                "BUILD_ABORTED",
                "projection build was aborted before publication",
            );
            env.status = "aborted".to_string();
            env.root = Some(ctx.root_display.clone());
            env.data = Some(ctx.data.to_string_lossy().to_string());
            env
        }
        Err(BuildError::Scan(message)) => {
            let mut env = Envelope::fail("index", "SCAN_FAILED", message);
            env.status = "error".to_string();
            env.root = Some(ctx.root_display.clone());
            env.data = Some(ctx.data.to_string_lossy().to_string());
            env
        }
        Err(BuildError::Store(err)) => {
            let mut env = Envelope::new("index");
            env.root = Some(ctx.root_display.clone());
            env.data = Some(ctx.data.to_string_lossy().to_string());
            index::envelope_store_error(&mut env, &err);
            env.notes.push(
                "the previous accepted snapshot (if any) was not modified by this failure"
                    .to_string(),
            );
            env
        }
    }
}

fn run_status(ctx: &Context) -> Envelope {
    let mut env = Envelope::new("status");
    env.root = Some(ctx.root_display.clone());
    env.data = Some(ctx.data.to_string_lossy().to_string());
    let declared = scan::declared_scope(&ctx.root, &ctx.policy);
    env.coverage = build::empty_coverage(&declared);
    match index::open_latest(&ctx.data) {
        Ok(latest) => {
            if !projection_matches_root(&latest, &ctx.root) {
                return foreign_projection(ctx, "status", None);
            }
            if !projection_matches_authority(&latest, ctx) {
                return unavailable_projection(ctx, "status", None, "POLICY_MISMATCH",
                    "stored projection belongs to different policy or extraction rules and was not used");
            }
            let fresh = freshness(ctx, &latest);
            if !scope_inputs_match(&latest, &fresh) {
                return unavailable_projection(ctx, "status", None, "SCOPE_CHANGED",
                    "current scope could not confirm the stored projection; it was not used");
            }
            env.snapshot = Some(index::snapshot_view(
                &latest,
                fresh.status,
                fresh.changed.clone(),
                fresh.reasons.clone(),
                &fresh.declared,
            ));
            env.coverage = latest.data.coverage.clone();
            env.status = if fresh.status == "FRESH" {
                "ok".to_string()
            } else {
                "stale".to_string()
            };
            env.ok = true;
            if fresh.status == "STALE" {
                env.notes.push(
                    "the accepted projection is served as STALE; freshness compares actual raw bytes, not HEAD/mtime"
                        .to_string(),
                );
                if !fresh.changed.paths().is_empty() {
                    env.notes
                        .push(format!("changed paths: {}", fresh.changed.paths().join(", ")));
                }
            } else {
                env.notes.push(
                    "FRESH means the declared raw-byte scope and policy match; semantic completeness is not claimed"
                        .to_string(),
                );
            }
            if let Some(current) = &fresh.current {
                env.coverage.files_scanned = current.files.len();
                env.coverage.denied = current.denied;
                env.coverage.skipped_symlinks = current.skipped_symlinks;
                env.coverage.skipped_ignored = current.skipped_ignored;
                env.coverage.oversize = current.oversize;
                env.coverage.unreadable = current.unreadable;
            }
            env
        }
        Err(err) => {
            env.status = "no_index".to_string();
            env.ok = true;
            env.error = Some(ErrorView {
                code: err.code().to_string(),
                message: err.message().to_string(),
                retryable: matches!(err, StoreError::Corrupt(_) | StoreError::Io(_)),
            });
            if let Ok(current) = scan::scan(&ctx.root, &ctx.policy, &ScanOptions::default()) {
                env.coverage = scan::coverage_from_scan(&current, &declared);
                env.coverage.notes.push(
                    "no accepted projection; current raw-byte scope was scanned for coverage only"
                        .to_string(),
                );
            }
            env
        }
    }
}

fn run_impact(ctx: &Context, options: &CliOptions) -> Envelope {
    let requested = options.target.clone().unwrap_or_default();
    let declared = scan::declared_scope(&ctx.root, &ctx.policy);
    let latest = match index::open_latest(&ctx.data) {
        Ok(l) => l,
        Err(err) => {
            return impact_without_index(ctx, options, &requested, &declared, err);
        }
    };
    if !projection_matches_root(&latest, &ctx.root) {
        return foreign_projection(ctx, "impact", Some((options, &requested)));
    }
    if !projection_matches_authority(&latest, ctx) {
        return unavailable_projection(ctx, "impact", Some((options, &requested)), "POLICY_MISMATCH",
            "stored projection belongs to different policy or extraction rules and was not used");
    }
    let fresh = freshness(ctx, &latest);
    if !scope_inputs_match(&latest, &fresh) {
        return unavailable_projection(ctx, "impact", Some((options, &requested)), "SCOPE_CHANGED",
            "current scope could not confirm the stored projection; it was not used");
    }
    let mut env = Envelope::new("impact");
    env.root = Some(ctx.root_display.clone());
    env.data = Some(ctx.data.to_string_lossy().to_string());
    env.snapshot = Some(index::snapshot_view(
        &latest,
        fresh.status,
        fresh.changed.clone(),
        fresh.reasons.clone(),
        &fresh.declared,
    ));
    env.coverage = latest.data.coverage.clone();
    env.limits.depth = options.depth;
    env.limits.max_edges = options.limit;
    env.limits.max_unknowns = options.max_unknowns;
    if fresh.status == "STALE" {
        env.notes.push(
            "answer is based on the accepted STALE snapshot; changed paths are listed in snapshot.changed_paths"
                .to_string(),
        );
        if !fresh.changed.paths().is_empty() {
            env.notes
                .push(format!("changed paths: {}", fresh.changed.paths().join(", ")));
        }
    }
    if options.require_fresh && fresh.status != "FRESH" {
        env.status = "stale".to_string();
        env.ok = false;
        env.error = Some(ErrorView {
            code: "STALE".to_string(),
            message: "the accepted projection does not match current raw bytes and --require-fresh was set"
                .to_string(),
            retryable: true,
        });
        env.target = Some(TargetView {
            kind: "unresolved".to_string(),
            requested,
            ..Default::default()
        });
        return env;
    }
    let project = Project::new(&latest.data);
    let target = project.find_target(&requested);
    env.target = Some(project.target_view(&requested, &target));
    match target {
        TargetMatch::Ambiguous(candidates) => {
            env.status = "error".to_string();
            env.ok = false;
            env.error = Some(ErrorView {
                code: "AMBIGUOUS_TARGET".to_string(),
                message: "target matches more than one symbol/file; use a path or a fuller qualified name"
                    .to_string(),
                retryable: false,
            });
            env.notes.push(format!("candidates: {}", candidates.join(", ")));
            env
        }
        TargetMatch::NotFound => {
            let pattern = fallback_pattern(&requested);
            match fallback::text_scan(
                &ctx.root,
                &ctx.policy,
                &pattern,
                options.limit.min(100),
                None,
            ) {
                Ok(f) => {
                    env.status = "partial".to_string();
                    env.ok = true;
                    env.fallback = Some(f.view);
                    env.coverage = f.coverage;
                    env.unknowns = f.unknowns;
                    env.error = Some(ErrorView {
                        code: "TARGET_NOT_FOUND".to_string(),
                        message: "target is not a known file/symbol/package in the accepted snapshot; textual fallback is shown"
                            .to_string(),
                        retryable: true,
                    });
                    env.notes.push(
                        "fallback hits are text, not resolved dependencies; this is not proof of no dependency"
                            .to_string(),
                    );
                    env
                }
                Err(message) => Envelope::fail("impact", "FALLBACK_FAILED", message),
            }
        }
        _ => {
            let (mut consumers, mut transitive, mut unknowns, _total_code_edges) =
                project.impact_edges(&target, options.depth, options.limit);
            let (doc_edges, doc_unknowns) = project.doc_edges_for(&target);
            consumers.extend(doc_edges);
            unknowns.extend(doc_unknowns);
            consumers.sort_by(|a, b| edge_sort(a).cmp(&edge_sort(b)));
            consumers.dedup_by(|a, b| {
                a.kind == b.kind
                    && a.from.path == b.from.path
                    && a.from.line == b.from.line
                    && a.to.path == b.to.path
                    && a.to.symbol == b.to.symbol
            });
            let consumers_total = consumers.len();
            let transitive_total = transitive.len();
            consumers.truncate(options.limit);
            if consumers.len() < consumers_total {
                transitive.truncate(options.limit / 2);
            } else {
                transitive.truncate(options.limit.saturating_sub(consumers.len()));
            }
            let truncated_edges =
                consumers.len() < consumers_total || transitive.len() < transitive_total;
            let (mut contracts, mut checks) = project.contracts_for(&target);
            contracts.truncate(100);
            checks.truncate(100);
            // Generated/excluded inputs are a coverage limitation on every path,
            // including an otherwise empty answer.
            for g in latest.data.coverage.generated.iter().take(20) {
                unknowns.push(UnknownView {
                    kind: "generated".to_string(),
                    path: Some(g.path.clone()),
                    line: g.line,
                    name: None,
                    reason: "generated/out-of-tree input is outside the index; include!/build.rs expansion was not performed"
                        .to_string(),
                    status: "unknown".to_string(),
                });
            }
            for p in latest.data.coverage.partial_files.iter().take(20) {
                unknowns.push(UnknownView {
                    kind: "partial_parse".to_string(),
                    path: Some(p.path.clone()),
                    line: p.line,
                    name: None,
                    reason: "tree-sitter ERROR nodes make extracted edges partial".to_string(),
                    status: "partial".to_string(),
                });
            }
            unknowns.sort_by(|a, b| {
                a.kind
                    .cmp(&b.kind)
                    .then_with(|| a.path.cmp(&b.path))
                    .then_with(|| a.line.cmp(&b.line))
                    .then_with(|| a.name.cmp(&b.name))
            });
            unknowns.dedup_by(|a, b| {
                a.kind == b.kind && a.path == b.path && a.line == b.line && a.name == b.name
            });
            let total_unknowns = unknowns.len();
            let truncated_unknowns = total_unknowns > options.max_unknowns;
            unknowns.truncate(options.max_unknowns);
            env.limits.edges_total = consumers_total + transitive_total;
            env.limits.unknowns_total = total_unknowns;
            env.limits.truncated_edges = truncated_edges;
            env.limits.truncated_unknowns = truncated_unknowns;
            env.limits.max_edges = options.limit;
            env.limits.max_unknowns = options.max_unknowns;
            env.limits.depth = options.depth;
            env.consumers = consumers;
            env.transitive = transitive;
            env.contracts = contracts;
            env.checks = checks;
            env.unknowns = unknowns;
            let target_files: std::collections::BTreeSet<String> = project
                .target_files(&target)
                .into_iter()
                .collect();
            let target_generated = latest
                .data
                .coverage
                .generated
                .iter()
                .any(|g| target_files.contains(&scan::rel_key(&g.path)));
            let target_partial = latest
                .data
                .coverage
                .partial_files
                .iter()
                .any(|p| target_files.contains(&scan::rel_key(&p.path)));
            let specific_unknown = env.unknowns.iter().any(|u| {
                let in_target = u
                    .path
                    .as_ref()
                    .map(|p| target_files.contains(&scan::rel_key(p)))
                    .unwrap_or(false);
                match u.kind.as_str() {
                    "external_macro" | "unsupported_language" | "partial_parse" | "generated" => {
                        in_target
                    }
                    _ => true,
                }
            });
            let partial = specific_unknown || target_generated || target_partial;
            env.status = if fresh.status == "STALE" {
                "stale".to_string()
            } else if partial {
                "partial".to_string()
            } else if env.consumers.is_empty()
                && env.transitive.is_empty()
                && env.contracts.is_empty()
                && env.checks.is_empty()
            {
                "empty".to_string()
            } else {
                "ok".to_string()
            };
            env.ok = true;
            if env.status == "partial" {
                env.notes.push(
                    "no resolved edge is reported as absence: unknowns/generated/partial coverage remain"
                        .to_string(),
                );
            }
            if fresh.status == "STALE" {
                env.coverage.notes.push(
                    "coverage is from the accepted snapshot; current bytes may differ (STALE)"
                        .to_string(),
                );
            }
            for check in &mut env.checks {
                check.status = "suggested".to_string();
                check.not_run = true;
            }
            env.notes.push(
                "checks are suggestions from docs/registry; fgraph did not execute them".to_string(),
            );
            env
        }
    }
}

fn projection_matches_root(latest: &index::Latest, root: &std::path::Path) -> bool {
    scan::path_key(std::path::Path::new(&latest.manifest.root)) == scan::path_key(root)
}

fn projection_matches_authority(latest: &index::Latest, ctx: &Context) -> bool {
    latest.manifest.policy_hash == ctx.policy.hash
        && latest.manifest.extractor == crate::model::EXTRACTOR_ID
        && latest.manifest.index_schema == crate::model::INDEX_SCHEMA
}

fn scope_inputs_match(latest: &index::Latest, fresh: &Freshness) -> bool {
    let Some(current) = &fresh.current else { return false; };
    if current.unreadable > 0 { return false; }
    let old: BTreeMap<_, _> = latest.manifest.extra_inputs.iter()
        .map(|f| (scan::rel_key(&f.rel), f.sha256.clone())).collect();
    let now: BTreeMap<_, _> = current.extra_inputs.iter()
        .map(|f| (scan::rel_key(&f.rel), f.sha256.clone())).collect();
    old == now
}

/// The data directory has an accepted snapshot, but it was built for another
/// root. Do not return that snapshot's paths, symbols, contracts or coverage.
fn foreign_projection(
    ctx: &Context,
    command: &str,
    impact: Option<(&CliOptions, &str)>,
) -> Envelope {
    unavailable_projection(ctx, command, impact, "ROOT_MISMATCH",
        "the index data directory holds a snapshot for a different root; that snapshot was not used")
}

fn unavailable_projection(
    ctx: &Context,
    command: &str,
    impact: Option<(&CliOptions, &str)>,
    code: &'static str,
    message: &str,
) -> Envelope {
    let mut env = Envelope::new(command);
    env.root = Some(ctx.root_display.clone());
    env.data = Some(ctx.data.to_string_lossy().to_string());
    env.status = "no_index".to_string();
    env.ok = true;
    env.error = Some(ErrorView {
        code: code.to_string(),
        message: message.to_string(),
        retryable: false,
    });
    let declared = scan::declared_scope(&ctx.root, &ctx.policy);
    env.notes.push(
        "FRESH is not claimed: this root has no accepted snapshot in the data directory".to_string(),
    );
    if let Some((options, requested)) = impact {
        env.target = Some(TargetView {
            kind: "unresolved".to_string(),
            requested: requested.to_string(),
            ..Default::default()
        });
        let pattern = fallback_pattern(requested);
        match fallback::text_scan(
            &ctx.root,
            &ctx.policy,
            &pattern,
            options.limit.min(100),
            Some((
                code,
                message,
            )),
        ) {
            Ok(f) => {
                env.coverage = f.coverage;
                env.fallback = Some(f.view);
                env.unknowns = f.unknowns;
                env.notes.push(
                    "fallback is textual and limited to the current allowed scope; the stored projection was not used"
                        .to_string(),
                );
                env
            }
            Err(message) => {
                let mut fail = Envelope::fail(command, "FALLBACK_FAILED", message);
                fail.root = Some(ctx.root_display.clone());
                fail.data = Some(ctx.data.to_string_lossy().to_string());
                fail.coverage = build::empty_coverage(&declared);
                fail
            }
        }
    } else {
        match scan::scan(&ctx.root, &ctx.policy, &ScanOptions::default()) {
            Ok(current) => {
                env.coverage = scan::coverage_from_scan(&current, &declared);
                env.coverage.notes.push(
                    "coverage is the current allowed scope only; the stored projection was not used"
                        .to_string(),
                );
            }
            Err(e) => {
                env.coverage = build::empty_coverage(&declared);
                env.notes
                    .push(format!("selected root could not be scanned: {e}"));
                env.status = "error".to_string();
                env.ok = false;
            }
        }
        env
    }
}

fn impact_without_index(
    ctx: &Context,
    options: &CliOptions,
    requested: &str,
    declared: &str,
    err: StoreError,
) -> Envelope {
    let mut env = Envelope::new("impact");
    env.root = Some(ctx.root_display.clone());
    env.data = Some(ctx.data.to_string_lossy().to_string());
    env.target = Some(TargetView {
        kind: "unresolved".to_string(),
        requested: requested.to_string(),
        ..Default::default()
    });
    let pattern = fallback_pattern(requested);
    let is_corrupt = matches!(err, StoreError::Corrupt(_));
    match fallback::text_scan(
        &ctx.root,
        &ctx.policy,
        &pattern,
        options.limit.min(100),
        Some((err.code(), err.message())),
    ) {
        Ok(f) => {
            env.status = if is_corrupt { "partial" } else { "no_index" }.to_string();
            env.ok = true;
            env.coverage = f.coverage;
            env.fallback = Some(f.view);
            env.unknowns = f.unknowns;
            env.error = Some(ErrorView {
                code: err.code().to_string(),
                message: format!(
                    "{}; textual fallback over the declared scope is shown",
                    err.message()
                ),
                retryable: matches!(err, StoreError::Corrupt(_) | StoreError::Io(_)),
            });
            env.notes.push(
                "fallback is textual and not a resolved dependency; build an index for graph evidence"
                    .to_string(),
            );
            env.notes.push(format!("declared scope: {declared}"));
            env
        }
        Err(message) => {
            let mut fail = Envelope::fail("impact", "FALLBACK_FAILED", message);
            fail.root = Some(ctx.root_display.clone());
            fail.data = Some(ctx.data.to_string_lossy().to_string());
            fail.coverage = build::empty_coverage(declared);
            fail
        }
    }
}

fn freshness(ctx: &Context, latest: &index::Latest) -> Freshness {
    let declared = scan::declared_scope(&ctx.root, &ctx.policy);
    let first = match scan::scan(&ctx.root, &ctx.policy, &ScanOptions::default()) {
        Ok(scan) => scan,
        Err(e) => {
            return Freshness {
                status: "STALE",
                changed: ChangeSet::default(),
                reasons: vec![format!("current raw-byte scan failed: {e}")],
                current: None,
                declared,
            };
        }
    };
    // A single pass can read a mixture if a writer changes a file during the
    // scan. Compare two passes and refuse to call the mixture FRESH.
    let second = match scan::scan(&ctx.root, &ctx.policy, &ScanOptions::default()) {
        Ok(scan) => scan,
        Err(e) => {
            return Freshness {
                status: "STALE",
                changed: ChangeSet::default(),
                reasons: vec![format!("freshness verification scan failed: {e}")],
                current: Some(first),
                declared,
            };
        }
    };
    let during = scan::compare_scans(&first, &second);
    let current = second;
    let current_digest = scan::scope_digest(
        &scan::path_key(&ctx.root),
        &ctx.policy.hash,
        &current.files,
        &current.extra_inputs,
    );
    let mut reasons = Vec::new();
    if !during.is_empty() {
        reasons.push("files changed during the freshness scan; values are not a stable snapshot".to_string());
    }
    if latest.manifest.extractor != crate::model::EXTRACTOR_ID {
        reasons.push(format!(
            "extractor changed: accepted {}, current {}",
            latest.manifest.extractor,
            crate::model::EXTRACTOR_ID
        ));
    }
    if latest.manifest.index_schema != crate::model::INDEX_SCHEMA {
        reasons.push(format!(
            "index schema changed: accepted {}, current {}",
            latest.manifest.index_schema,
            crate::model::INDEX_SCHEMA
        ));
    }
    if latest.manifest.policy_hash != ctx.policy.hash {
        reasons.push("policy/config hash changed".to_string());
    }
    let changed = compare_manifest(&latest.manifest, &current);
    if current_digest == latest.manifest.scope_digest && reasons.is_empty() {
        Freshness {
            status: "FRESH",
            changed,
            reasons,
            current: Some(current),
            declared,
        }
    } else {
        if !changed.is_empty() {
            reasons.push(format!(
                "raw bytes differ at {} path(s)",
                changed.paths().len()
            ));
        }
        if current_digest != latest.manifest.scope_digest && reasons.is_empty() {
            reasons.push(
                "declared scope digest differs (possibly .gitignore/config or file set)"
                    .to_string(),
            );
        }
        Freshness {
            status: "STALE",
            changed,
            reasons,
            current: Some(current),
            declared,
        }
    }
}

fn compare_manifest(old: &crate::model::SnapshotManifest, current: &scan::ScanOutcome) -> ChangeSet {
    let mut a: BTreeMap<String, (String, String)> = BTreeMap::new();
    for f in old.files.iter().chain(old.extra_inputs.iter()) {
        a.insert(scan::rel_key(&f.rel), (f.rel.clone(), f.sha256.clone()));
    }
    let mut b: BTreeMap<String, (String, String)> = BTreeMap::new();
    for f in current.files.iter().chain(current.extra_inputs.iter()) {
        b.insert(scan::rel_key(&f.rel), (f.rel.clone(), f.sha256.clone()));
    }
    let mut change = ChangeSet::default();
    for (k, (rel, v)) in &b {
        match a.get(k) {
            None => change.added.push(rel.clone()),
            Some((_, old_v)) if old_v != v => change.modified.push(rel.clone()),
            _ => {}
        }
    }
    for (k, (rel, _)) in &a {
        if !b.contains_key(k) {
            change.removed.push(rel.clone());
        }
    }
    change.added.sort();
    change.removed.sort();
    change.modified.sort();
    change
}

fn fragment_path(env: &Envelope, requested: &str) -> Option<String> {
    if let Some(target) = &env.target {
        if matches!(target.kind.as_str(), "package" | "ambiguous") {
            return None;
        }
        if let Some(path) = &target.path {
            if !path.trim().is_empty() {
                return Some(path.clone());
            }
        }
    }
    let req = requested.trim().replace('\\', "/");
    if req.is_empty() || req.contains("::") {
        return None;
    }
    if req.contains('/') || req.contains('.') {
        Some(req)
    } else {
        None
    }
}

fn usable_snapshot(env: &Envelope, ctx: &Context) -> Option<index::Latest> {
    if env.snapshot.is_none() {
        return None;
    }
    if let Some(err) = &env.error {
        match err.code.as_str() {
            "SCOPE_CHANGED" | "POLICY_MISMATCH" | "ROOT_MISMATCH" | "NO_INDEX"
            | "SCHEMA_MISMATCH" | "INDEX_CORRUPT" => return None,
            _ => {}
        }
    }
    let latest = index::open_latest(&ctx.data).ok()?;
    if !projection_matches_root(&latest, &ctx.root) || !projection_matches_authority(&latest, ctx) {
        return None;
    }
    Some(latest)
}

fn attach_fragment(env: &mut Envelope, ctx: &Context, requested: &str) {
    let Some(path) = fragment_path(env, requested) else {
        return;
    };
    let latest = usable_snapshot(env, ctx);
    let read = match scan::read_for_fragment(&ctx.root, &ctx.policy, &path) {
        Ok(read) => read,
        Err(_) => return,
    };
    let snapshot_sha = latest.as_ref().and_then(|latest| {
        let wanted = if read.rel.is_empty() { path.as_str() } else { read.rel.as_str() };
        latest
            .manifest
            .files
            .iter()
            .find(|file| scan::rel_key(&file.rel) == scan::rel_key(wanted))
            .map(|file| file.sha256.clone())
    });
    env.fragment = Some(crate::fragment::from_source(
        &read,
        snapshot_sha.as_deref(),
        latest.is_some(),
        0,
        0,
    ));
}

fn fallback_pattern(requested: &str) -> String {
    let req = requested.trim();
    if let Some((_, name)) = req.rsplit_once("::") {
        return name.to_string();
    }
    let last = req
        .replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or(req)
        .to_string();
    if let Some(stem) = last.strip_suffix(".rs") {
        return stem.to_string();
    }
    if let Some(stem) = last.strip_suffix(".slint") {
        return stem.to_string();
    }
    if let Some(stem) = last.strip_suffix(".md") {
        return stem.to_string();
    }
    last
}

fn edge_sort(e: &crate::model::EdgeView) -> (usize, String, u32, String, String) {
    (
        e.depth,
        e.from.path.clone(),
        e.from.line.unwrap_or(0),
        e.kind.clone(),
        e.to.symbol.clone().or(e.to.path.clone()).unwrap_or_default(),
    )
}

pub fn human(env: &Envelope) -> String {
    let mut out = String::new();
    out.push_str(&format!("fgraph {}: {}\n", env.command, env.status));
    if let Some(s) = &env.snapshot {
        out.push_str(&format!(
            "snapshot: {} generation={} files={} root={}\n",
            s.status, s.generation, s.files, s.root
        ));
        if !s.changed_paths.is_empty() {
            out.push_str(&format!("changed: {}\n", s.changed_paths.join(", ")));
        }
    }
    if let Some(t) = &env.target {
        out.push_str(&format!(
            "target: {} {}{}\n",
            t.kind,
            t.path.clone().unwrap_or_default(),
            t.symbol.clone().map(|s| format!(" ({s})")).unwrap_or_default()
        ));
        if !t.ambiguous.is_empty() {
            out.push_str(&format!("ambiguous: {}\n", t.ambiguous.join(", ")));
        }
    }
    if let Some(fragment) = &env.fragment {
        out.push_str(&format!(
            "fragment: {} {} lines {}-{} {} addressed={} usable={}\n",
            fragment.path,
            fragment.coverage,
            fragment.line_start,
            fragment.line_end,
            fragment.freshness,
            fragment.addressed,
            fragment.usable_as_known
        ));
    }
    if !env.consumers.is_empty() {
        out.push_str("consumers:\n");
        for e in &env.consumers {
            out.push_str(&format!(
                "  {} {}:{} -> {}{} [{}] {}\n",
                e.kind,
                e.from.path,
                e.from.line.unwrap_or(0),
                e.to.path.clone().unwrap_or_default(),
                e.to
                    .symbol
                    .clone()
                    .map(|s| format!("::{s}"))
                    .unwrap_or_default(),
                e.status,
                e.basis
            ));
        }
    }
    if !env.transitive.is_empty() {
        out.push_str("transitive:\n");
        for e in &env.transitive {
            out.push_str(&format!(
                "  hop{} {} {}:{} -> {} [{}] {}\n",
                e.depth,
                e.kind,
                e.from.path,
                e.from.line.unwrap_or(0),
                e.to.path.clone().unwrap_or_default(),
                e.status,
                e.basis
            ));
        }
    }
    if !env.contracts.is_empty() {
        out.push_str("contracts:\n");
        for c in &env.contracts {
            out.push_str(&format!(
                "  {} {}:{} [{}] {}\n",
                c.id, c.source.path, c.source.line.unwrap_or(0), c.status, c.surfaces
            ));
        }
    }
    if !env.checks.is_empty() {
        out.push_str("checks (not run):\n");
        for c in &env.checks {
            out.push_str(&format!(
                "  {}  [{}:{}]\n",
                c.command, c.source.path, c.source.line.unwrap_or(0)
            ));
        }
    }
    if !env.unknowns.is_empty() {
        out.push_str("unknowns:\n");
        for u in &env.unknowns {
            out.push_str(&format!(
                "  {} {}:{} {} - {}\n",
                u.kind,
                u.path.clone().unwrap_or_default(),
                u.line.unwrap_or(0),
                u.name.clone().unwrap_or_default(),
                u.reason
            ));
        }
    }
    if let Some(f) = &env.fallback {
        out.push_str(&format!(
            "fallback: {} ({} hits, trustworthy={})\n",
            f.kind, f.total_hits, f.trustworthy
        ));
        for h in &f.hits {
            out.push_str(&format!("  {}:{}\n", h.path, h.line));
        }
    }
    if let Some(e) = &env.error {
        out.push_str(&format!("error: {} - {}\n", e.code, e.message));
    }
    for n in &env.notes {
        out.push_str(&format!("note: {n}\n"));
    }
    let _ = (now_ms(), Loc::file(""), ContractView::default(), CheckView::default(), Coverage::default());
    out
}

// Keep imports used by downstream callers/tests explicit.
pub fn _unused(_: &SnapshotView) {}
