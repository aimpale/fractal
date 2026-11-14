# fractal-control

Control is the authority/runtime kernel used by the [common execution host](../execution/README.md):
native Codex can delegate an authorized whole goal to official dsh, receive its
durable result, and continue the same work/native thread. The host owns the
native connection; the window and common CLI are clients. CLIs retain their
loops, tools and auth. No universal ACP/MCP or second primary of one session.

The former standalone invoice proof is dated evidence, not the general command
contract. Current delivery/acceptance is in [NEXT](../NEXT.md). New host/native
integration must pass its own exact-candidate proof; this README is not that proof.

## Supported scope

Origin for the legacy private route: new private Codex thread, one owner of
all host inputs, `read-only` policy. Experimental dynamic-tool registration
supplies `fractal_delegate`; the host-owned connection and native
thread/turn/call envelope identify the caller. Arguments cannot issue
permission.

Addressed return does not open that private thread. The host records the
selected ordinary Codex thread as the immutable return target, runs official
dsh, and later sends one turn on that same thread. Grok and dsh are not
return primaries. A missing or different thread is refused or blocked before
a fresh thread is created.

The original accepted native proof used Codex0.167.1; the new binding reports
0.167.2. Critical public-source bodies were compared in
dev/sol/execution-architecture-20261113/engineers/sol/VERSION-DELTA-0.167.2.md.
Local binary-to-upstream build provenance and exact Context7 version coverage
remain unknown; source comparison is not a new atomic turn/start guarantee.

Worker: official dsh 0.2.2-rc.1 headless, **explicit workspace-write grant**,
`approval-policy never`. The installed profile lacks read-only: that request is
Unsupported before launch, never silently replaced. Other/unconfined rights
are unsupported in this slice. Models/efforts remain native adapter data.

Native permission enforcement retains its documented limits; this is a
same-user cooperating scope, not a claim of complete OS/read isolation.
Canonical cwd must match the frozen grant. Authority home/project overlap,
authority hard links and project reparse points are rejected. Admission is
bounded to 10,000 entries/32 levels.

User-data file effects remain scoped by the frozen project grant. Native
runtime/profile/session effects belong to the provider. Worker TMP/TEMP inherit
the parent environment, as in ordinary native execution; Fractal creates no
project temp root and adds no writable grant for temporary storage. The native
Windows ACL provider requires its ambient temp parent outside the canonical
workspace and creates a random private temp capability per session/workspace.
An invalid inherited temp stays fail-closed in that provider; Fractal does not
invent a replacement path or relax workspace-write/approval-policy never.

The installed 0.2.2-rc.1 provider's disposal hook revokes its private temp grants
and removes only its own private temp directories; standing workspace ACEs
remain the native reuse cache. Cleanup errors are logged. A crash or forced
process termination can skip that hook, so residue cleanup is not guaranteed.
Fractal never recursively removes the global TEMP directory. These are native
adapter/runtime effects, not an expansion of the common project grant.

`turn/start` is not an atomic conditional start. Return requires a private
owner-controlled thread, confirmed native idle/terminal state and no pending
approval/input. Unexpected native activity, reused turn id or lost receipt is
blocked/Unknown, never resent. Shared/resumed origins, auto-turn/collaboration
and reconnect are unsupported return routes.

## Authority and lifecycle

OS share-denied file lease: one writer; writable Store retains the lease by
`Arc` even if moved from Owner. Observers inspect bounded owned private DB/WAL
copies; SQLite does not open a rejected original even read-only. Declared schema,
identity and versions are checked before original writer pragmas/DDL; new schema2
initializes atomically. Experimental schema1 is preserved and unsupported.
Changing source during preflight is an inspection limit, not proof of schema
corruption; observer failure does not authorize a new effect or replay.

The grant freezes project root, worker filesystem right, task, destination,
assignment limit and return right. Immutable assignment fixes the native
target. Same ID/different payload conflicts; same intent/new ID reuses without
dispatch. Primary/worker presend and return possibly-sent records precede
effects. Crash/ack loss stays Unknown. Existing primary intent cannot replay.
Result and pending notification commit atomically. Stale/late contributions
remain inspectable; continuation requires its matching receipt and target.

Live-owner revoke reports requested until adopted in the authority transaction;
native stop is separate. Unreadable/malformed policy input fails closed. Budget
expiry/control failure revokes further effects before cleanup. Observer exit
does not revoke work. No reboot autostart or resident recovery.

Documented CreateProcessW creates a suspended child, assigns a private
kill-on-close job, then ResumeThread uses the returned primary handle. Only
stdio handles inherit. RAII handles failure cleanup and descendants; unrelated
processes/shared services are not killed.

Frames cap before allocation: 256 KiB, queues 32, finite local-write ACK through
a separate writer. Overflow is an explicit protocol fault. Task text is bounded
and partials preserved. Stderr retains only counts/fixed causes; RPC error
message/data/stack are excluded before persistence/cross-CLI return. Receipt,
model-reported use and independent usefulness acceptance remain different.

## Use and integration

User/technical commands, general work and GUI use [fractal.exe](../execution/README.md#пользование).
The commands below reproduce the former standalone proof on a **separate fresh
CONTROL_HOME**, never the active execution home. Rust checks share the one target
and writer assigned by the current task; executable delivery is outside target.

```powershell
cargo test --locked --manifest-path control\Cargo.toml `
  --target-dir C:\Users\admin\fractal\dev\build-cache\rust
cargo build --release --locked --manifest-path control\Cargo.toml `
  --target-dir C:\Users\admin\fractal\dev\build-cache\rust
fractal-control start --home CONTROL_HOME --project invoice --cwd PROJECT `
  --task-file TASK --extra-file INSTRUCTIONS `
  --dsh-permission-mode workspace-write --timeout-secs 180 `
  --model MODEL --effort EFFORT --expect 304.30
fractal-control status --home CONTROL_HOME
fractal-control inspect --home CONTROL_HOME --work WORK_ID
fractal-control revoke --home CONTROL_HOME --work WORK_ID
```

Executable/native home/patch paths can be supplied; defaults address the
installed Windows CLIs. Homes are passed to native CLI only. Control does not
open/copy/hash their auth/profile contents.

Public seam: Owner, StartRequest/ExecutionPolicy, RuntimeConfig/Runtime,
read-only Store/InspectView, Notification::envelope(). The latter has typed
delegated_result origin and causal IDs. Automatic returns must not enter a
direct-user memory-command preparation path. Window projects state and sends
trusted commands; one authority owns execution independently of viewers.

Exact candidate/proof/review/checks/retention are indexed by
`dev/sol/control-backend-20261112/RESULT-Sol.md` outside this worktree. Root accepted
d7b1d1b and merged it into dev as13f761e2; executable is outside the build cache.
The current launcher still contains the invoice proof scenario and its expected
output contract. Its reusable owner/outbox is a foundation for a general runner,
not evidence that arbitrary work or window integration already works. Main is unchanged.
