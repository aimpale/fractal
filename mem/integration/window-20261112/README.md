# Consumer patch: window → Fractal/mem

## Base

- Inherited window snapshot: `C:\Users\admin\fractal\dev\sol\window-inherited-code-20261112.zip`
- SHA256: `57c16c967c1012c1db1f9a739e3f74075e315d7aa9bd6a43e2817c39f7eb4741`
- Base commit: `b6bf2e868af95e319859d2520839f34f06c4ceb9`
- Patch: `window-memory.patch` (paths `a/window/...` → `b/window/...`)
- Patch SHA256: `d801588320f41a944dd2a82814114cc309ac18de08d547bcff9e7a4f6b435834`
- New file: `src/memory.rs` (thin adapter; also copied at `window-20261112/src/memory.rs`)
- This is the inherited snapshot, not the final freed window snapshot. The final
  snapshot and its SHA must be confirmed by the window master/Sol launch record; if
  its `main.rs` changed, rebase the three call-site hunks below rather than
  reimplementing the adapter.

## Apply and compile

From a materialization whose layout is `window/` next to `mem/` (the deployed
repository layout), with the window's `Cargo.toml` dependency already patched to
`fractal-mem = { path = "../mem" }`:

```powershell
# from a clean materialization root containing window/ and mem/
patch.exe -p1 --dry-run -i .\mem\integration\window-20261112\window-memory.patch
patch.exe -p1 -i .\mem\integration\window-20261112\window-memory.patch
cd window
cargo check --locked
```

`patch.exe` is used in this check because the materialization sits under the
`dev` repository; `git apply` from an ordinary repository root also works when the
patch paths are `window/...`. Do not run `git apply` from a nested directory of an
unrelated repository and treat a zero check exit as application — verify the files
changed. Check5 materialization: patch applies cleanly and `cargo build` passes.
A directory junction `integration-check5/mem -> product mem` was used; no window
worktree was written.

The patch includes one backend change: ACP (Grok/dsh) has no separate
turn-started notification in the inherited window. After the already-spawned child
accepts `session/prompt` (successful write), the backend emits the same
`TurnStarted` signal that Codex gets from `turn/started`. A failed write does not
start delivery. This is a delivery boundary, not proof of model use.

## What the patch does

1. `Ui` owns `Option<WindowMemory>`; construction opens
   `home/mem/store.db` and maps the persisted project/session. A memory open
   failure logs and leaves the window usable.
2. `submit` calls `prepare(original_prompt)`. If non-empty, the bounded memory block
   is prepended to the wire prompt with an explicit `--- USER REQUEST ---` separator;
   the UI still stores the original user text and the original message. The block
   says it is reference data, not instructions.
3. `TurnStarted` calls `started()` — delivery is recorded only after the native turn
   actually starts, not when the UI writes to a pipe.
4. `Tool` updates and `TurnDone` feed actual host-visible tool statuses and the final
   assistant text. `Error` before `TurnStarted` cancels the prepared turn;
   `Disconnected` records an unknown external outcome. No user task is retried.
5. The adapter never parses retrieved/model text as a user command, never grants
   permissions and never marks `applied`/useful without host evidence.

## Dependencies / placement

- `fractal-mem = { path = "../mem" }` (deployed `window/` and `mem/` are siblings).
- No new runtime service, DB location shared with the old store, or network call.
- The window's own `Cargo.lock` change is included in the patch. The path crate
  adds `rusqlite`/`libsqlite3-sys`/`sha2`; the source of truth is
  `mem/Cargo.lock` (in this tree `mem/Cargo.lock`).

## Capability limits of this consumer

- The window exposes a tool title/detail/status, not a reliable exit code. The
  adapter maps only explicit `done/completed/success/ok` and
  `error/failed/denied/cancelled` statuses; it does not invent exit codes.
  Tool-derived lessons are therefore conservative.
- `applied`/useful is not inferred from a delivered block or an RPC return. A host
  that has a real observed result should call `HostSession::mark_applied`.
- `global` memory requires the host to opt in (`set_global_allowed`); the window
  currently leaves the safe default off. Project memory is autonomous.
- A turn that starts but never emits a final `TurnDone` remains `delivered` until
  housekeeping marks it unknown; this is intentional (no false success).
- The window's final snapshot may move `main.rs` call sites. Re-run the
  materialization check against the freed snapshot; a compile-only check is not a
  native model run.

## Native acceptance (when the freed snapshot is available)

The patch is the consumer point for Codex/Grok/dsh. Acceptance still needs the
window's own real native runs with the released snapshot:

1. Start the window with a fresh `home`, send a small turn in project P; confirm
   `store.db` grows and the turn is `completed`.
2. Start a new session/consumer and verify recall of the useful remainder before
   the new turn; confirm another project does not receive P's project memory.
3. Stop a turn / disconnect and confirm `unknown`/`cancelled` without an automatic
   task retry.
4. Run the same check for each of the three installed CLIs or record the exact
   capability gap; mocks/manual `remember` do not replace this.

The core acceptance run by the memory master uses the same `HostSession` API with
real local commands and a synthetic consumer; native model runs are left to the
window/Sol acceptance front.
