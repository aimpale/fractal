<p align="center"><img src="docs/hero.png" alt="Fractal: a dark desktop workspace in front of a star, planets and the glowing Fractal mascot" width="100%"></p>

> **Status:** early preview, shared for evaluation. Not ready for use yet.

# Fractal

**One window for a human and several AI executors — with the *work*, not the chat, as the thing that survives.**

Fractal is a Windows desktop workspace for AI work, written in Rust and Slint. You keep your own sessions in tabs, the composer talks to Grok Build CLI, Codex, dsh (DeepSeek) and ML.AI, and when a piece of the work should run elsewhere you hand it to a background executor explicitly — with its rights, its edition and its result.

The app is the product of a system, not a chat wrapper: every delegation is a proposal with an author, a goal, an expected result, a criterion and an executor; every assignment has rights, an edition and a result; memory carries its grounds and can be revoked; and the project describes itself through a small passport file.

## How it works

The person works through one composer. A send goes to an executor. A delegation carries rights into the control journal. Memory keeps its grounds, and the project passport goes out with each ordinary send.

```mermaid
flowchart LR
  Human --> Composer
  Composer --> Codex
  Composer --> GrokBuild["Grok Build CLI"]
  Composer --> dsh
  Composer --> Rights["Delegation rights"]
  Rights --> Journal["Control journal"]
  Memory["Memory with grounds"] --> Composer
  Passport["Project passport"] --> Composer
```

### Repository layout

| Path | Contains |
|---|---|
| `codebox/` | One composed operation, `fractal.codebox/1`, for the dsh and Grok profiles, inside the caller's rights |
| `control/` | Assignments, their rights, editions and results, in a SQLite journal |
| `docs/` | The README banner, `hero.png` |
| `execution/` | The host: sessions, native bindings, IPC, and the only writer of session state |
| `graph/` | `fgraph`, a read-only source index |
| `mem/` | Memory with grounds, scope and revocation, in its own SQLite store |
| `packaging/` | Release passport, artifact checks, backup and restore |
| `qa/` | The after-working-window QA harness |
| `tests/` | Test harnesses for the release utility, codebox, and the after-working-window checks |
| `window/` | The Slint window and its client. It draws host state and does not write it |
| `fractal.md` | The project passport, read into each ordinary send |
| `AGENTS.md` | Notes for an agent working in this repository |
| `build.ps1` | Offline build of all ten manifests |

## The problem

Agent work fragments. The conversation lives in one tool, the plan in another, the shell and the index in a third, and a delegation disappears into a fourth window. A new session starts cold, re-decides what was already decided, and the human becomes the only shared memory between the tools.

Fractal's answer is to make the *logical work* the unit: one window, one primary session, explicit delegation, an explicit return that changes what the primary session does next, and a record of what was accepted and on what ground.

## What it does

- **One surface, several sessions.** A window with logical tabs: the primary session, other primary tabs, delegated background sessions and their events. The host owns input, admission and state; the window renders a projection of it.
- **Any of four executors behind one composer.** Grok (Grok Build CLI), Codex, dsh/DeepSeek and ML.AI. Each continues its own conversation by the full native UUID; switching executors keeps the permitted context and reconciles the rights of the previous binding.
- **Delegation as a proposal, not a side effect.** The main agent composes the assignment in the origin chat — author, goal, expected result, criterion, proposed executor. The user can amend the proposal and choose the recipient. Explaining the goal is not permission to start.
- **A control journal.** Assignments, their rights and their editions live in SQLite. A returned result is admitted only after checking the recipient, the rights and the state (`route::admit_return`, `scheduler::decide`). Delivery of changed conditions to dependent participants is a separate, explicit boundary.
- **Memory with grounds.** Knowledge is stored with its scope, its source and a revocation condition, in its own SQLite base. On a direct turn `AutomaticMemory` selects admissible memory before the send and processes the outcome afterwards.
- **A project passport.** `fractal.md` in a project root is read by the host and injected into the native input together with the common instruction on every ordinary send. A delivery receipt records the bytes actually handed over.
- **Activity you can audit.** The window projects the latest substantive Control event for a running work, with its source and time kept separate from the host's current stage; an unknown value is shown as unknown, not guessed.
- **A source index.** `fgraph` is a standalone CLI that indexes sources; the host validates the `basis` and `impact` fragment it is given before acting and returns `basis_stale` when the ground is out of date.
- **A composed operation inside the caller's rights.** `codebox` exposes one `fractal.codebox/1` interface to the dsh and Grok profiles, so a whole multi-step operation runs under the caller's permissions instead of widening them.
- **Packaging with provenance.** A release carries a passport: artifact list, SHA-256 per artifact, runtime resources and their Git paths, plus backup and restore checks.

## Architecture

| Layer | Crate | Owns |
|---|---|---|
| View | `window/r4/ui`, `window/r4/assets` | Layout, styling, accessibility (Slint) |
| Window client | `window/src` | Tab choice, draft, rendering; typed host commands and the projection of host state |
| Host | `execution` | Logical session, native binding, input ownership, admission and events; IPC; `state/state.json` |
| Control | `control` | Assignment, its rights, edition and result; SQLite journal; return admission and scheduling |
| Memory | `mem` | Knowledge, grounds, scope and revocation; its own SQLite schema |
| Graph and codebox | `graph`, `codebox` | Source projection and one composed operation within the caller's rights |
| Delivery | `packaging`, `main` | Release passport, artifact provenance and rollback |

The window and the host exchange typed commands and events over a **Windows named pipe**. The host is the single writer of session state; the window never mutates it directly.

## Executors

| Executor | Native route | Note |
|---|---|---|
| Grok | Grok Build CLI | Continues by native UUID; `codebox` exposes `fractal.codebox/1` to the Grok profile |
| Codex | app-server | The default composition for the first user release |
| dsh (DeepSeek) | headless | Read-only cap; native outcome classification |
| ML.AI | ML.AI CLI | Continues by native UUID |

The role of a background executor is confirmed by the pair of the main and the child CLI **and** by the actual recipient of the result — not by the name of the model.

## Built with Grok

Fractal is developed with Grok Build, and Grok Build CLI is one of its native executors: the composer continues a Grok conversation by its full native UUID, a Grok session can be a delegated background executor under explicit rights, and `codebox` exposes the `fractal.codebox/1` interface to the Grok profile so a multi-step operation runs inside the caller's permissions. Codex remains the default composition for the first user release; the other executors, Grok included, are selectable behind the same composer.

## Build

Requirements: Windows, Rust 1.95+, the Windows SDK (`rc.exe`, for the application icon resource), and the crate dependencies of the seven packages below.

```powershell
# one package
cargo build --release --manifest-path window/Cargo.toml

# every package, offline, with the build artefacts kept outside the checkout
.\build.ps1 -TargetDir C:\build\fractal
```

`build.ps1` builds all ten manifests (`execution`, `window`, `control`, `mem`, `codebox`, `graph`, `packaging` and three test harnesses) with `--release --offline --locked`, continues after a failure and exits with the first failure code. Offline builds require the dependency cache to be populated beforehand.

## Status

The current build is **v1 — `workbench-6f93405`**, built from commit `6f93405` on 2026-12-03 and published as a GitHub Release in this repository. The source continues past that commit.

Known boundaries, stated honestly: the MCP bus with a separate rights broker is a proposal, not a shipped feature; automatic index launching from the window is separate work; cross-executor context handover and compaction are still being verified. The internal development documentation (the "paper" that governs this product) is kept separately and is in Russian; this README is the English overview.
