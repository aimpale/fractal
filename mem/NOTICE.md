# Notices and provenance

## Fractal/mem code

The Rust crate in this directory is new code written for the 12.11.2026 task. It is
not a copy of the historical Python/Rust `fractalmem` implementation. Historical
files were read as a behavioural oracle for a small number of concepts:

- turn begin/end and bounded delivery (`episode.py`, `select.py`, `fc-talk`);
- automatic capture/teacher and weak points around independence (`capture.py`,
  `teacher.py`);
- lifecycle/forget and migration hazards (`lifecycle.py`, `store.py`, `migrate.rs`);
- the old rusqlite/lockfile direction and the known future-schema / partial-delete
  counterexamples documented by Sol.

The historical root `dev/dsh08/archive/corpus/CURRENT/fractal-recovery/src/fractalmem/`
carries the Apache License 2.0 (`LICENSE`). No source file was copied verbatim into
this crate; the old tree was not modified. If a future change copies any historical
source, the Apache-2.0 notice and the exact source path/commit must travel with it.

## Dependencies

- `rusqlite 0.40.2` (MIT) with `libsqlite3-sys 0.38.2` (MIT) and bundled SQLite
  3.53.2 (public domain). SQLite source ID is reported by `status`.
- `serde 1.0.229` / `serde_json 1.0.154` (MIT/Apache-2.0).
- `sha2 0.10.9` (MIT/Apache-2.0).
- Dev-only `tempfile 3.27.0` (MIT/Apache-2.0).

Exact resolved versions and checksums are in `mem/Cargo.lock`. The crate does not
link a system SQLite by default; `bundled` is intentional so the runtime engine and
the reviewed version are the same artifact.

## Standards / documentation

- SQLite FTS5, WAL, secure-delete, integrity-check, snapshot and `foreign_keys`
  behaviour followed the primary SQLite documentation; Context7
  `/websites/sqlite_docs` was queried (unversioned, indexed coverage unknown).
- `rusqlite` API/version evidence: Context7 `/rusqlite/rusqlite/v0.40.2` (tag 0.40.2).
- The repository's own `MEMORY.md` and Sol's research/decision notes define the
  product contract; this README does not replace them.

## Data

No real user database, `~/.fractalmem`, `~/.codex`, `.codex-arch`, private tree or
native profile was read or written by the tests. Test databases and snapshots live
under `dev/mem-runtime` and temporary directories. The product default is a new
`%LOCALAPPDATA%\Fractal\mem` domain, not the historical home.
