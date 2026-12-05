# Fractal

Project passport for this repository. Fractal reads `fractal.md` from a project root and hands it to the executor together with the common instruction on every ordinary send.

## What this project is

The product source of Fractal: a Windows desktop workspace (Rust + Slint) where one primary AI session delegates parts of a logical work to background executors — Codex, Grok, dsh (DeepSeek), ML.AI.

## Build

```powershell
.\build.ps1 -TargetDir C:\build\fractal
```

Ten manifests, `--release --offline --locked`, build artefacts outside the checkout.

## Source map

| Path | Contains |
|---|---|
| `window/` | Slint UI, window client, brand and mascot assets |
| `execution/` | host: sessions, native bindings, IPC, instructions |
| `control/` | assignments, rights, editions, SQLite journal |
| `mem/` | memory with grounds, scope and revocation |
| `graph/` | fgraph source index CLI |
| `codebox/` | composed operation within the caller's rights |
| `packaging/` | release passport and artifact verification |

## Notes for an executor

- Do not commit `target/` or local paths.
- The host is the only writer of session state.
- The detailed working documentation of the product is kept separately from this repository.
