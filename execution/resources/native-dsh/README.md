# D3 native dsh adapter

The ordinary Codex → dsh route runs the shipped `headless` profile. The host uses `FRACTAL_DSH_CMD` when supplied, then looks for `dsh.cmd` or `dsh.exe` on PATH. On Windows the npm `dsh.cmd` launcher starts Node through the system `cmd.exe`. `FRACTAL_DSH_HOME` selects the native profile home. A successful turn requires a final event and a successful process exit. [Host adapter](../../src/backend.rs)

## Observed native contract

The compatibility fixture was measured with **dsh 0.2.2-rc.1** on Windows.

- launcher: `resources/runtime/cli/bin/dsh.cmd`
- profile: `$DSH_HOME/profiles/headless`
- bundles: `@deepseek-ai/dsh-base` + `@deepseek-ai/dsh-headless`
- ordinary flags: `--profile`, `--json`, `--session-id`, `--permission-mode`,
  `--approval-policy`, `--add-dir`, task on stdin with `-`
- native permissions: `read-only`/`ask`, `workspace-write`/`ask`,
  `danger-full-access`/`never`
- live `--json` events: `session`, `status`, `text`, `thinking`, `tool_call`,
  `tool_result`, `final`
- durable session events: `session`, `permission/preset`, `sandbox/mode`,
  `approval/policy`, `turn/start`, `turn/end`, `step/start`, `step/end`,
  `user/message`, `system/message`, `assistant/attempt`, `assistant/message`,
  `tool/call`, `tool/result`, `job/registered`, `job/settled`,
  `agent/inbox/spliced`, `request/header`, `request/context`, `session/title`,
  `session-log-deepseek/delivery-accepted`
- projection cache: `storages/session_projcache/sessions/<id>.json` (version 7)
- durable log: `sessions/<cwd-tag>/<id>/session.v4.jsonl.zstd` (format 4)

`request/header.data.header.config` is the authoritative observed
provider/model/maxTokens/reasoningEffort. The plain projection cache carries
model and permissions but not effort; effort requires the durable log decoder.

## What the adapter does

- builds the exact headless launch plan and keeps the task on stdin;
- adds only `DSH_HOME`/`DSH_AGENTS_HOME` to the environment;
- strictly parses the live JSONL and computes a terminal outcome only from a
  committed `final` plus an observed process exit;
- claims custody by exact session + cwd + profile + owner epoch + terminal
  token + (optional) renderer token; one cwd is not one session;
- reads the plain native projection/history and provides the bounded Node-zstd
  decoder command plan for the durable log;
- reports real capabilities and limits, including unavailable TUI/pending common
  tools. It never sets model/effort and never invents a tool or endpoint.

## Standalone adapter API

1. Construct `DshNativeConfig` with the owner's isolated `DSH_HOME`, absolute
   cwd, `headless` profile, grant, patch roots and terminal token.
2. `DshNativeAdapter::plan(&LaunchRequest)` returns `LaunchPlan`; the host owns
   process creation, `.cmd` quoting, stdin, timeout and teardown.
3. Feed each stdout line to `NativeMain::observe_line`; call
   `authorize_input()` immediately before admitting native input; call
   `finish(ExitObservation)` when the process exits.
4. `capabilities()` is presentation/limits data, not a grant. The host still
   checks its actual right and attempt.
5. For history content, run `NativeHomeReader::node_zstd_command` through the
   host's bounded process layer, then `parse_jsonl` the decoded output.
6. g4 supplies one common-tool patch via `LaunchRequest.patches`; the adapter
   hashes and passes it with `--patch`. Memory delivery needs a supported native
   plugin (or the SDK/Web prompt surface); prepending memory to the user task is
   not a supported delivery.

## Focused checks

```text
cargo test --offline --locked --manifest-path execution/Cargo.toml --test dsh_native
```

The suite uses synthetic homes and a fake JSONL peer. The ignored real-log check
requires the owner-provided `DSH_D3_HOME`, `DSH_D3_NODE` and `DSH_D3_SESSION`
and only reads the native log.
