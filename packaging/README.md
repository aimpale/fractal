# fractal-release

Production release verification and synthetic recovery utility for the d5 lane.
It owns no second release registry, no installer, no GUI and no live user data.
The current producer manifest (`releases/<id>/release.json`) is consumed directly.

## What it proves

1. **Release identity.** `verify` reads the selected manifest and checks the
   declared source/runtime commit, every artifact path, byte count, SHA-256 and
   the declared native profile. A wrong binary, profile or schema is refused
   before any execution.
2. **Cold start.** `cold-start` runs only the declared `fractal.exe` with
   `host --home <fresh synthetic home>`. It requires state version 4 and a clean
   idle exit; it never starts the window, a model, an installer or a live home.
3. **Last client.** `last-client` starts the real host and one real IPC client
   in a dedicated process, holds the client past the 20 s idle grace, then drops
   it and requires a clean host exit. The owned host is killed only by its exact
   handle on timeout.
4. **Restore with current withdrawals.** `restore` uses the existing
   `fractal_mem::Memory::restore`, which replays the authoritative current
   inactive status/revision rows over an older snapshot. The utility refuses a
   stale authority before publishing a target, requires at least one declared
   `--expect-retracted` whenever the authority already carries inactive control
   rows, and verifies the restored status of every declared withdrawal plus
   every current control row.
5. **Incompatible reader.** `reader-check` fingerprints a synthetic home before
   and after. A declared old reader must refuse a current state/memory store and
   leave every byte unchanged. A named old executable is run on a private copy,
   never on a live home.
6. **Whole-home backup/recovery.** `backup-home` copies an offline current home
   (`state/state.json`, `control.db`, the command journal, `mem/`) with a content
   manifest; locks and internal `.tmp` scratch are excluded. `restore-home` stages
   a complete new directory, applies the current memory withdrawal register to the
   backed-up memory store through the existing restore caller, verifies state,
   journal, control and memory, and publishes the new home with one directory
   rename. A failure leaves the requested target absent.
7. **No-project working files.** Conversation files without a project live inside
   the managed Workbench at `<home>/noproject/<session_id>`, so the whole-home
   copy contains them and the stable conversation ID survives a move. Backup
   carries a verified old home-adjacent `fractal-noproject-scratch/<home-sha256>/
   <session_id>` directory into the same in-Workbench location; restore rewrites
   the stored `scratch_path` to the new home and requires every referenced
   directory to be present. A stored path that names another home or another ID
   is refused (`foreign_scratch_binding`), never adopted. A manifest-listed file
   missing from the archive is named exactly (`backup_file_missing`) and the
   sources are left untouched; an older archive with no conversation directory
   reports `scratch_missing_in_backup` with the exact session and relative path.

## Commands

```powershell
cargo run --offline --manifest-path packaging/Cargo.toml -- verify --manifest RELEASE.json --json
cargo run --offline --manifest-path packaging/Cargo.toml -- cold-start --manifest RELEASE.json --home SYNTHETIC_HOME --json
cargo run --offline --manifest-path packaging/Cargo.toml -- reader-check --home SYNTHETIC_HOME --declared-state-version 3 --json
cargo run --offline --manifest-path packaging/Cargo.toml -- old-reader --old-exe OLD_FRACTAL.exe --home SYNTHETIC_HOME --json
cargo run --offline --manifest-path packaging/Cargo.toml -- restore --authority STORE.db --snapshot SNAP.db --target NEW.db --expect-retracted ID --json
cargo run --offline --manifest-path packaging/Cargo.toml -- backup-home --home AUTHORITY --backup BACKUP --json
cargo run --offline --manifest-path packaging/Cargo.toml -- restore-home --backup BACKUP --authority CURRENT --home NEW_HOME --expect-retracted ID --json
cargo run --offline --manifest-path packaging/Cargo.toml -- last-client --home SYNTHETIC_HOME --cwd SYNTHETIC_PROJECT --json
```

Exit codes: `0` proof passed, `3` explicit refusal/failed proof, `4` live attach
unavailable (environment boundary, not a product effect).

## Boundaries

- No GUI, desktop input, shortcut, installer, real profile contents, auth/history
  or live user home.
- A restore target must be new. Even a historical overwrite request is refused;
  the utility never deletes an existing target.
- An old reader is executed only against a private copy under the evidence/work
  directory. Paths and bytes are fingerprinted; symlinks are refused.
- The old installer is not run or reused. Its useful boundary is narrower:
  verify every artifact first, execute only the selected executable, and refuse
  before writes when the reader/store pair is incompatible. It is not a
  side-by-side install, update, rollback or uninstall implementation.
- Full Slint/release links remain with the wave integrator; this utility links
  only the existing execution/memory libraries and the selected EXE.

## Test lane

`tests/release/` contains the integration tests and the `release-probe` helper
used for the real lifetime process. Pinned-release and real old-reader tests are
explicit (`--ignored`) because they need the published release/evidence paths.
