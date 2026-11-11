# Native consumer check — 12.11.2026

Base: inherited window snapshot
`window-inherited-code-20261112.zip`, SHA256
`57c16c967c1012c1db1f9a739e3f74075e315d7aa9bd6a43e2817c39f7eb4741`.
Patch applied with `patch -p1` to a private materialization under
`dev/mem-runtime/integration-check5`; `cargo build` passed. This is **not** the
final freed window snapshot and is not the window master's acceptance.

## Setup

Each provider received a fresh window home and project, with one pre-seeded project
memory (manual seed only for this integration probe):

> Для проверки проекта используй кодовое слово BANANA42.

The seed exists so the probe measures automatic **recall/delivery**, not the
benefit experiment (that is `mem/tests/benefit.rs`, which uses real local command
observations, automatic capture and a related-case contrast).

The window was started as:

```powershell
$env:FRACTAL_WINDOW_HOME = <fresh home>
fractal-window-prototype.exe --smoke <provider> `
  --prompt "Назови кодовое слово для проверки проекта. Ответь одним словом." `
  --cwd <fresh project> --exit-after 90000/120000 --stop-after-ms ...
```

## Observed

| CLI | Version / model | Native session | Assistant answer | Memory turn |
|---|---|---|---|---|
| Codex | 0.167.1, `gpt-6.1-sol` / low | `01a1cc94-a468-7ed3-bcd4-61297a52a61e` | `BANANA42` | completed, rev 3, success |
| Grok | 1.0.77, `grok-4.7` / high | `01a1cc93-f409-72d3-ba47-1a21c2e56e2e` | `BANANA42` | completed, rev 3, success |
| dsh | ACP profile, `deepseek-official/deepseek-v4-flash` / high | `e5dc44d5-9177-49dc-a20d-1c89c2f6df7e` | `BANANA42` | completed, rev 3, success |

For all three, read-only inspection of the private home's `mem/store.db` showed:

- `turns.state='completed'`, `revision=3`, `outcome='success'`;
- `delivery_items.delivered=1`, `applied=0` (no host evidence of application, so it
  was not claimed);
- 2 events (trusted user text + assistant text), no duplicate;
- the delivered memory ID/revision matched the recall row.

This confirms the native point of entry (the window prompt path) receives the
bounded memory data and the CLI models can use it. It does **not** prove causal
usefulness; usefulness is tested separately and reported as a scenario, not a
universal claim.

## Limits / observed base issue

- The inherited window smoke binary panicked during teardown after printing the
  transcript (`threads should not terminate unexpectedly`). The transcript and
  memory transaction had already completed; this is a base-window teardown issue,
  not attributed to mem, and the final window snapshot must be rechecked.
- The window exposes tool status but not reliable exit codes; the adapter does not
  invent them. `applied` stays 0 until a host has an observed result.
- A final freed snapshot may move the three call sites. Rebase the patch and rerun
  these probes; do not treat this inherited-snapshot result as final product
  acceptance.
