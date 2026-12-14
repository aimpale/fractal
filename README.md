<p align="center"><img src="docs/hero.png" alt="Fractal: a dark desktop workspace in front of a star, planets and the glowing Fractal mascot" width="100%"></p>

# Fractal

![Status](https://img.shields.io/badge/status-early%20preview-yellow) ![Version](https://img.shields.io/badge/version-v1--workbench--6f93405-blue) ![Platform](https://img.shields.io/badge/platform-Windows-blue) ![Stack](https://img.shields.io/badge/stack-Rust%201.95%2B%20%7C%20Slint%20%7C%20SQLite-lightgrey)

> One window for a human and several AI executors — with the *work*, not the chat, as the thing that survives.

> [!WARNING]
> **Early preview**, shared for evaluation. Not ready for use yet.

Fractal is a Windows desktop workspace, written in Rust and Slint. One composer talks to Grok Build CLI, Codex, dsh (DeepSeek) and ML.AI. Work that should run elsewhere is handed off as an explicit delegation, with rights, an edition and a result.

## The problem and the solution

Agent work fragments. The conversation, the plan, the shell and the index each live in a different tool, and a delegation disappears into another window. A new session starts cold and re-decides what was already decided. The person becomes the only shared memory.

Fractal makes the logical work the unit.

| Before | After |
|---|---|
| Several tools, none of them the record | One window and one primary session |
| A delegation that leaves no trail | An explicit handoff, and a return that changes what the primary session does next |
| A new session that starts from nothing | A record of what was accepted, and on what ground |

## Core capabilities

- **One surface, several sessions.** Logical tabs for the primary session, other primary tabs, and delegated background sessions. The host owns input, admission and state. The window draws a projection of that state.
- **Four executors, one composer.** Grok Build CLI, Codex, dsh (DeepSeek) and ML.AI. Grok and ML.AI continue by the full native UUID. The verified provider switch is Codex to dsh; a refused switch leaves the previous binding unchanged.
- **Delegation is a proposal.** The proposal carries a task and an observable expected result. It grants no permission, does not start a worker, and cannot choose the recipient. The person can amend it and choose who receives it.
- **Memory with grounds.** Knowledge is stored with its scope, its source and a revocation condition. On a direct turn, `AutomaticMemory` selects admissible memory before the send and records the outcome afterwards.
- **A project passport.** `fractal.md` in a project root is UTF-8 text, at most 32 KiB. The host injects it into the native input together with the common instruction on every ordinary send. A delivery receipt records the bytes that were actually handed over.
- **Activity you can audit.** The window shows the latest substantive Control event for a running work. Its source and time stay separate from the host's current stage. An unknown value is shown as unknown.

## How it works

The person works through one composer. A send goes to an executor. A delegation carries rights into the control journal. Memory keeps its grounds, and the project passport goes out with each ordinary send.

```mermaid
flowchart LR
  Human --> Composer
  Composer --> Codex
  Composer --> GrokBuild["Grok Build CLI"]
  Composer --> dsh
  Composer --> MLAI["ML.AI"]
  Composer --> Rights["Delegation rights"]
  Rights --> Journal["Control journal"]
  Memory["Memory with grounds"] --> Composer
  Passport["Project passport"] --> Composer
```

The passport is not a parsed schema. The host reads `<project>/fractal.md` as text. This repository's own passport starts like this:

```markdown
# Fractal

Project passport for this repository. Fractal reads `fractal.md` from a project root and hands it to the executor together with the common instruction on every ordinary send.
```

A delegation proposal is the `fractal_delegate` tool. The host stores `task` as the goal and `expected_result` as the criteria. Extra fields are rejected.

```json
{
  "task": "Check that the passport is injected on an ordinary send",
  "expected_result": "The delivery receipt records the passport bytes"
}
```

## Build

Requirements: Windows, and a Rust toolchain new enough for the window (`rust-version` 1.95 in `window/Cargo.toml`; the other crates declare 1.92). The window uses Slint 1.19. On Windows the window build links the committed resource `window/assets/app.res`.

```powershell
# one package
cargo build --release --manifest-path window/Cargo.toml

# every package, offline, with the build artefacts kept outside the checkout
.\build.ps1 -TargetDir C:\build\fractal
```

`build.ps1` builds ten manifests with `--release --offline --locked`: `execution`, `window`, `control`, `mem`, `codebox`, `graph`, `packaging`, and the harnesses `tests/release`, `tests/codebox` and `tests/after-working-window`. It continues after a failure and exits with the first failure code. An offline build needs the dependency cache populated beforehand.

## Under the hood

- **Control journal.** Assignments, rights and editions live in SQLite (`rusqlite` 0.41.1, bundled, in `control` and `mem`). A returned result is admitted only after `route::admit_return` checks the recipient, the rights and the state. `scheduler::decide` releases a delivery when authority is current and the primary thread is idle. One recipient's block does not hold another.
- **A source index.** `fgraph` indexes sources by the bytes it actually read. Before the host acts on a `basis` or `impact` fragment, it checks that the ground is still current and returns `basis_stale` when it is not.
- **Codebox stays inside the caller's rights.** `fractal-codebox` exposes one interface, `fractal.codebox/1`, to the dsh and Grok profiles. A multi-step operation runs under the caller's grant. It does not widen it.
- **Release provenance.** A release carries a passport: the artifact list, SHA-256 and size of each artifact, runtime resources and their Git paths, plus backup and restore checks (`fractal-release`).
- **One writer.** The window and the host exchange typed commands and events over a Windows named pipe. The host is the only writer of session state, including `state/state.json`. The window never writes it.

## Architecture

| Layer | Crate | Owns |
|---|---|---|
| View | `window/r4/ui`, `window/r4/assets` | Layout, styling, accessibility (Slint) |
| Window client | `window` (`fractal-window`) | Tab choice, draft, rendering; typed host commands and the projection of host state |
| Host | `execution` (`fractal-execution`, binary `fractal`) | Logical session, native binding, input ownership, admission and events; IPC; `state/state.json` |
| Control | `control` (`fractal-control`) | Assignment, its rights, edition and result; SQLite journal; return admission and scheduling |
| Memory | `mem` (`fractal-mem`) | Knowledge, grounds, scope and revocation; its own SQLite schema |
| Graph and codebox | `graph` (`fgraph`), `codebox` (`fractal-codebox`) | Source projection, and one composed operation within the caller's rights |
| Delivery | `packaging` (`fractal-release`) | Release passport, artifact provenance, backup and restore |

## Executors

| Executor | Native route | Note |
|---|---|---|
| Grok | Grok Build CLI | Continues only by the exact native UUID. A Grok session can be a delegated background executor under explicit rights. `codebox` exposes `fractal.codebox/1` to the Grok profile. |
| Codex | app-server | Ordinary chat. The coordinated private mode is `codex-dsh-private-v1`. Codex is the default composition for the first published build. |
| dsh (DeepSeek) | headless | The verified switch is Codex to dsh. dsh receives the confirmed Codex scope, not a guessed one. `codebox` also binds the dsh profile. |
| ML.AI | ML.AI CLI | Continues by the full native UUID. |

A background executor is confirmed by the pair of the main and the child CLI, and by the actual recipient of the result, not by the name of the model. Fractal is developed with Grok Build. The other executors, Grok included, are selectable behind the same composer.

## Repository layout

| Path | Contains |
|---|---|
| `codebox/` | One composed operation, `fractal.codebox/1`, for the dsh and Grok profiles, inside the caller's rights |
| `control/` | Assignments, their rights, editions and results, in a SQLite journal |
| `docs/` | The README banner, `hero.png` |
| `execution/` | The host: sessions, native bindings, IPC, and the only writer of session state |
| `graph/` | `fgraph`, a read-only source index |
| `mem/` | Memory with grounds, scope and revocation, in its own SQLite store |
| `packaging/` | Release passport, artifact checks, backup and restore |
| `qa/` | The after-working-window QA harness (not one of the ten `build.ps1` manifests) |
| `tests/` | Harnesses for the release utility, codebox, and the after-working-window checks |
| `window/` | The Slint window and its client. It draws host state and does not write it |
| `fractal.md` | The project passport, read into each ordinary send |
| `AGENTS.md` | Notes for an agent working in this repository |
| `build.ps1` | Offline build of all ten manifests |

## Status and known boundaries

The published build is **v1 — `workbench-6f93405`**, from commit `6f93405` (2026-12-03), released in this repository as tag `v1`. The source continues past that commit.

- [ ] The MCP bus with a separate rights broker is a proposal, not a shipped feature.
- [ ] Automatic index launching from the window is separate work.
- [ ] Cross-executor context handover and compaction are still being verified.

The internal development documentation is kept separately and is in Russian. This README is the English overview.

## License

All rights reserved during early preview. Full licensing terms will be published alongside the v1 installer release.
