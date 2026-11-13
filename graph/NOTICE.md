# fgraph notices and provenance

`graph/` is part of the Fractal project. It is not a verbatim copy of a
third-party application.

## Reused Fractal material

- `dev/sol/fractal-recon-20261112/graph/REPORT-graph-MVP-20261112.md`,
  `BRIEF.md`, `evidence/fixture`, `evidence/exp/src/bin/tsidx.rs` and
  `evidence/exp/harness/fresh.py` — research inputs and discriminating cases.
  The prototype is not the implementation.
- `dev/dsh08/archive/corpus/CURRENT/fractal-recovery/src/fractalcode/crates/fc-graph`
  (`scan.rs`, `lang/rust.rs`, `resolve.rs`, `store.rs` ideas) — same-project
  predecessor. Reused by usefulness: raw-byte content hash, deterministic tree
  walk that skips `target/`/VCS, leaf `use` bindings, symbol/qualified-name
  facts, and derivative-store separation. Not carried over: daemon/HTTP/MCP,
  HEAD freshness, mandatory 18-module/role/canonical layout, Python language
  layer, UI/page assets.
- `dev/dsh08` archive license/provenance remains with the old worktree; no
  third-party source file was copied into `graph/`.
- Fixture `graph/tests/fixtures/projA` is an extension of the recon fixture
  (`projA`: alias, re-export, macro, generated `include!`, cfg, method) with
  additional foreign same-name, denied/private, ignored, broken, Slint, Unicode
  and registry cases.

## Third-party crates

| Crate | Pin | License | Use |
|---|---|---|---|
| tree-sitter | 0.27.2 | MIT | Rust parser runtime |
| tree-sitter-rust | 0.24.2 | MIT | Rust grammar |
| rusqlite | 0.40.2, `bundled` | MIT | local derivative projection |
| serde | 1.0.229 | MIT OR Apache-2.0 | JSON model |
| serde_json | 1.0.154 | MIT OR Apache-2.0 | JSON model |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | raw-byte digest |
| tempfile | 3.27.0 | MIT OR Apache-2.0 | owned bounded preflight staging and test scratch; existing lock pin |

`Cargo.lock` is committed in `graph/`. No new global CLI/profile was installed.
The executable is linked from these crates; their license texts are available
from the crates.io packages and the local Cargo registry.

## Data

The index stores no whole source files. It stores relative paths, line numbers,
symbol/import/call names, bounded raw excerpts, document commands and registry
cells, short bases, statuses, package names and source locations. Content secret
detection is not provided by the path policy. The project's
files, Git index/refs/object store and live state/memory homes are outside the
write scope of every command.
