# fractal-release

The release utility verifies the selected `release.json` and exercises recovery with explicit homes. The Windows scripts below stage that same manifest and select a tested release in the existing shortcut.

## What it proves

1. **Release identity.** `verify` reads the selected manifest and checks the
   declared source/runtime commit, each artifact and runtime resource, their byte counts and SHA-256, and any declared native profile. Resources have their own entries.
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

## Stage and select a working release on Windows

Run these commands from the clean product checkout. Supply an external Cargo target directory reserved for this build. The producer builds the window, host, release utility and graph CLI. It copies tracked runtime resources from the same revision, verifies the staged files, then publishes the release with one directory rename.

```powershell
$revision = git rev-parse HEAD
$releaseId = 'workbench-' + $revision.Substring(0, 7)
./packaging/stage.ps1 -DestinationRoot $releases -ReleaseId $releaseId -TargetDir $buildTarget
$releaseDir = Join-Path $releases $releaseId
```

Set `$releases` to the product installation directory and `$buildTarget` to the temporary build directory. Exercise the exact staged pair in a separate Workbench and project. Check the existing user home with the selected reader before switching a live installation. After the trial, use the existing shortcut path as `$shortcut`.

```powershell
./packaging/activate.ps1 -Shortcut $shortcut -ReleaseRoot $releaseDir -ExpectedSource $revision
./packaging/activate.ps1 -Shortcut $shortcut -ReleaseRoot $releaseDir -ExpectedSource $revision -VerifyOnly
```

The second command checks the physical launcher against the verified release. Publish the installed target and the observed result through the [paper release method](../../../main2/repo/paper/01-operation/CHECKS.md). Retire superseded build directories after their last consumer has the result.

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

- The Rust verification probes use explicit test homes. The Windows activation helper changes only the named existing shortcut after the release trial.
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
explicit (`--ignored`). Set `FRACTAL_RELEASE_MANIFEST` for the chosen release or `FRACTAL_OLD_READER` for an old-reader check. The selected probe reports a missing input as a failure.
