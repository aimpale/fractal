# fractal-control

Minimal Fractal control backend: the thin owner between one trusted user-side
start request and existing native CLI loops.

This crate is a **technical candidate** for the control front. It is not product
canon, does not replace any native agent loop, and does not add a universal
ACP/MCP layer, a model scheduler, a daemon, a codebox, or a second fork loop.
Codex app-server remains the primary loop; official `dsh --profile headless`
remains the worker loop with its own tools, auth and session handling.

## What it implements

- logical work ID, separate from native connection/thread/turn/call IDs;
- immutable native binding for a work revision;
- a trusted start grant with an exact bounded task, destination, max
  assignments and continuation right;
- one Codex app-server child with a per-thread experimental dynamic tool
  `fractal_delegate`;
- prompt ACK of the delegate call (the call does **not** hold for the worker);
- one official dsh headless worker, run asynchronously;
- a durable result + pending-notification outbox commit;
- an event-reflex return only when the primary thread is confirmed idle and the
  current revision/grant still permits continuation;
- append-only evidence envelopes with causal refs and distinct
  host-observed/native-reported/model-reported/inferred statuses;
- a same-user CLI with `start`, `status`, `inspect`, `revoke`, `version`.

It intentionally does not implement a second turn while the primary is busy or
permission-blocked, model polling, a manual copy step, automatic retry after a
possibly-sent marker, or any fallback provider/model.

## Verified native path

The Windows runtime path was exercised end-to-end on 2026-11-12:

```
trusted CLI start
  -> Codex app-server 0.167.1 (authorized CODEX_HOME)
  -> dynamic tool fractal_delegate ACK in 1 ms
  -> official dsh 0.2.2-rc.1 headless worker (deepseek profile; native auth)
  -> useful bounded worker result + durable pending notification
  -> primary turn completed (confirmed idle)
  -> turn/start with toolOutput in the SAME native thread
  -> turn/started + functionCallOutput observed
  -> primary continuation turn completed with corrected invoice total
```

The runtime evidence, exact native bindings and bounded final texts are in the
handoff area, not in this repository. Raw JSON-RPC/stdout and chain-of-thought
are never retained. `thinking` events from dsh are counted and discarded.

## Build

All Cargo commands for this front use exactly one cache:

```powershell
$env:CARGO_TARGET_DIR='C:\Users\admin\fractal\dev\control-runtime\build-cache'
cargo test
cargo build --release
```

The candidate pins:

- `rusqlite 0.40.2` (bundled SQLite, same pin as `graph/` and `mem/`)
- `serde 1.0.229`, `serde_json 1.0.154`, `sha2 0.10.9`, `uuid 1.25.0`
- Rust 1.99.1, edition 2024, `rust-version 1.92`

No Slint/UI dependency and no new service runtime.

## CLI

```powershell
$exe = 'C:\Users\admin\fractal\dev\control-runtime\build-cache\release\fractal-control.exe'

& $exe start `
  --home C:\...\control-home `
  --project synthetic-invoice `
  --cwd C:\...\synthetic-project `
  --task-file control\examples\synthetic-invoice-task.txt `
  --extra-file control\examples\synthetic-invoice-extra.txt `
  --scope 'text-only invoice arithmetic check; no external writes' `
  --timeout-secs 240 `
  --expect 304.30 --expect 314.30 `
  --proof-dir C:\...\proof

& $exe status  --home C:\...\control-home
& $exe inspect --home C:\...\control-home --work work_...
& $exe revoke  --home C:\...\control-home --work work_... --reason 'user stop'
```

`status` and `inspect` are observers: they never acquire the owner lease, never
start work, and never change authority. Closing them cannot cancel owner work.
`start` is the owner while it runs. `revoke` writes a durable revoke intent; a
live owner applies it before new effects, and a CLI with no live owner can apply
it directly under the short owner lease.

Defaults for this host (all overridable, no silent fallback):

- Codex executable: installed `codex.exe` under the npm global package;
- child `CODEX_HOME`: `C:\Users\admin\.codex-arch` (path only; contents closed);
- dsh CLI: installed official `dsh.cmd`;
- child `DSH_HOME`: `C:\dsdev` (native consumption only; contents closed);
- native overlay: `C:\dsdev\profiles\headless\dsh-architect-20261109.patch.yml`;
- local overlay: `...\control-backend-20261112\native-master.patch.yml`
  (only restores native credentials/authorization/deepseek-account consumers);
- dsh permission preset: `workspace-write` (the installed profile advertises
  only `workspace-write` and `danger-full-access`; `read-only` is not available);
- primary sandbox: `read-only`, approval policy `on-request` (per-run
  configurable).

## Authority model

A start request is the only place authority is established. It fixes:

- project and scope text;
- the **exact** delegated task text;
- destination `dsh` and primary `codex` (other values are rejected explicitly);
- maximum assignments and whether a continuation return is allowed;
- the trusted requester string.

The model's `fractal_delegate` arguments are data. Only `{"task": "..."}` is
accepted. Any other field (provider, path, model, work_id, task_id, etc.) is
rejected as an authority/route expansion. The task must equal the granted text;
a mismatch is returned with `expected_task` so the model can correct it without
spending the grant. A rejected proposal creates no assignment and no worker.

Duplicate handling:

- same native call ID + same canonical payload -> existing assignment/ACK;
- same native call ID + different payload -> Conflict;
- a new native call ID with the same task -> existing assignment, no second
  dispatch;
- result and continuation rows are unique per assignment/notification, so an
  echo or duplicate return is not a new experience.

## Possibly-sent and Unknown

Before each native model/worker launch and before the result return, the owner
commits a presend/sending marker. The primary connection has a
`primary.launch.presend` event before spawn, the primary model turn has a
`primary.turn.presend` event before `turn/start`, the worker has a durable
`attempt` row in `presend`, and the return has a durable `notification.sending`
row. A crash after a marker means Unknown; the owner never automatically
retries. Full native history, an idle thread or a timeout is not proof that a
request was not delivered. A worker spawn that returns a synchronous OS error is
`spawn_failed` (no process started); a prompt-write failure after the process
exists is Unknown and its failure artifact is stored **blocked**, not delivered
as a normal result. A previous owner's `presend`/`running` attempt is recovered
as `unknown_after_crash`, and a `sending` notification as `unknown`.

## Revocation

`revoke` immediately closes the policy path for new effects: work, open
revisions and grants are marked revoked, pending notifications are blocked,
and no new assignment/worker/return is authorized. Native cancellation is a
separate observation:

- `attempt.native_cancel_requested_at_ms` records that the owner asked for it;
- `native_terminal` is only set from an observed native final/terminal;
- a killed worker or timed-out interrupt is not reported as confirmed native
  cancellation;
- revoke, owner shutdown and the run deadline map to distinct attempt states
  (`cancelled`, `interrupted`, `timed_out`), not one generic timeout;
- revocation never claims to undo a native effect that already happened.

A late worker result remains inspectable as `stale_revoked`; a late result for a
superseded revision remains `stale_revision`. Neither can reopen the new
revision or produce a return.

## Busy / permission

The return gate is a pure decision over journal state and the host-owned native
status:

- pending notification;
- current open revision and current continuation right;
- primary turn terminal, and a **confirmed idle** status observed after that
  terminal (a `thread/status/changed idle` notification or a native
  `thread/read` status query; `turn/completed` alone is not enough);
- no active `waitingOnApproval`/`waitingOnUserInput` flag;
- no latched pending permission/user-input denial.

A busy or permission-blocked primary keeps the notification pending. The owner
does not steer, does not inject a second turn, and does not auto-approve.
Command/file approval requests are explicitly declined; permission requests get
an empty grant; user-input requests are refused as "no human input". A denial
latches `pending_permission` until a later idle status with empty flags. Auto-
review denials are recorded and never bypassed through another tool or policy.
If no idle status notification arrives, the owner asks the native app-server
`thread/read` for the live status; this is a status read, not a model turn.

## Process ownership (Windows)

- One owner/writer per control home: a named mutex
  `Local\FractalControl-<hash>` held for the owner lifetime; a second owner is
  refused. The OS releases it on owner death.
- Each native child is spawned suspended, assigned to its own job object with
  `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, then resumed. Descendants created after
  resume inherit the job. A failure at any step kills only that child. The
  `.cmd` worker is launched through one explicit `cmd /S /C` command line so a
  later quoted patch path cannot be re-quoted by `cmd`; a spaced-path test
  covers that builder.
- `Turn`/`Kill` operations use only the job of the process this owner created;
  shared daemons/user processes are never killed.
- stderr is drained with a bounded tail; only a short redacted summary and byte
  counts are retained.
- Closing an observer does not close owner stdio. `start` exits after the
  bounded run and closes/kills only its own children.
- Named-mutex ownership is same-user cooperating scope, not hostile-process
  authentication or a sandbox.

## Storage / evidence seam

One SQLite file `<home>/control.db` (WAL, `synchronous=FULL`) holds:
`work`, `revision`, `grant`, `binding`, `assignment`, `call_alias`, `attempt`,
`result`, `notification`, `continuation`, `native_connection`, `event`,
`owner_epoch`.

The `event` table is append-only. Each row has a stable ID, producer, adapter
version, `host_observed|native_reported|model_reported|inferred`, an `observed`
boolean, and `refs_json` carrying the causal seam:

```
work/revision -> native connection/thread -> assignment -> attempt
              -> native outcome -> result artifact -> notification
              -> continuation turn
```

This is the typed seam Root's memory architect can consume later. It does not
depend on the memory DB and does not grant authority. Result preservation,
native receipt, model use and Sol/Root acceptance remain distinct; the runtime
records a **candidate** useful-continuation check, not product acceptance.

## Tests

`cargo test` covers:

- task expansion rejection and no grant spend;
- duplicate call/conflict and new-call intent reuse;
- presend crash -> Unknown, no retry;
- sending crash -> Unknown, scheduler no-retry;
- result + pending notification atomic rollback under an injected SQLite fault;
- revoke/blocked/late result, separate native-cancel request;
- superseded revision and stale result;
- observer/owner contention, observer read and no duplicate work;
- cross-process revoke marker applied by the live owner;
- duplicate result/continuation reuse/rejection and echoed text not delegating;
- evidence causal refs/epistemics;
- dsh final/json parser, thinking drop, exit0-without-text failure, honest
  permission-preset check;
- Windows suspended child + job assignment + owned-child kill (the test verifies
  direct-child assignment/kill; descendants inherit the job but the test does
  not spawn a grandchild);
- late native receipt/output is recorded as inspect-only and cannot transition
  an Unknown notification into accepted/observed;
- dsh `.cmd` launch with a spaced executable and patch path;
- Codex effort is a per-turn field, not a `thread/start` field.

The real native proof is described in the handoff `RESULT-dsh.md`; it is not a
test that runs on every `cargo test` because it consumes native auth/model work.

## Known limits / unsupported

- Codex `dynamicTools` is experimental in 0.167.1. This candidate proves it on
  the installed version only; it does not claim stability or cross-version
  support.
- One live owner process per home; no reconnect/resume of a dead app-server or
  native thread in this candidate. Pending notifications after restart are
  inspect-only and require explicit trusted handling; they are not resent.
  A crash during app-server setup is represented by the durable
  `primary.launch.presend` event plus the connection's
  `unknown_after_crash` status; there is no separate primary-attempt recovery
  row and no automatic primary launch.
- The `start` owner lifetime is the bounded run. If the deadline expires while
  the return is intentionally deferred (busy/permission) or Unknown, the owner
  exits and the durable row remains inspect-only; there is no resident/daemon
  owner in this candidate.
- No durable native idempotency claim. Delivery IDs are owner correlation keys;
  native history does not prove absence.
- dsh does not report the actual model/effort in its JSON events, and installed
  headless help exposes no model/effort flags. Those are native-profile
  selections; the run records the requested profile source and `actual=unknown`.
  The primary `--model`/`--effort` are per-run and applied to its own turns; the
  worker is never silently given a different adapter.
- The installed dsh profile does not expose `read-only`; the worker uses
  `workspace-write` in a fresh synthetic cwd with a text-only, no-tools task.
  This is not an OS sandbox claim.
- A revoke marker racing an already in-flight native write cannot undo that
  write; the marker gates the next effect.
- `max_assignments > 1` is accepted by the grant shape, but this candidate
  treats the exact task as the delegation intent and therefore reuses an
  existing assignment for a repeated task; it does not provide a multi-task
  batch API.
- Grok/Grok ACP is not wired as a runtime destination in this minimum. The
  capability matrix in the handoff records it as unsupported/unknown for this
  path.
- No hostile local-process authentication, no sandbox from filenames, no
  universal MCP/ACP.
- Child stdout is line-read into memory before the configured line-size check;
  stderr is capped while draining. A hostile/buggy native process that emits an
  enormous single line can allocate up to that line before it is rejected. The
  owner drains a bounded number of events per loop, but the channel itself is
  not yet byte-bounded.
- The Windows job test proves the direct child is assigned and killed; it does
  not spawn a grandchild, so descendant kill is an implementation property
  (job inheritance) rather than a separately exercised test.

## Integration seam for Root

The public library exposes:

- `Owner::open(home)` for the single writer/lease and owner epoch;
- `StartRequest`, `StartView`, grant/revision/binding types;
- `Store` observer/inspect queries and `InspectView`;
- `Runtime::new(&mut owner, work_id, RuntimeConfig).run()`;
- `RunOutcome` with checks, diagnostics, native IDs, result/notification/
  continuation refs and proof path.

A future window integration should read control state as an observer/projection
and send trusted start/revoke commands through this door. It must not write
`window` `state.json` from this crate or make the GUI selection an authority
source.
