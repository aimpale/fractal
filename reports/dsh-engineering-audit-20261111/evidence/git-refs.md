# Git refs — проверка и поимённое удаление

Дата: 11.11.2026. Рабочая копия: `C:\Users\admin\fractal-work\dsh07` (ветка `dsh/engineering-audit-20261111`). Удаление — только с `--force-with-lease=refs/heads/<ref>:<expected-head>`; серверной branch protection нет (`protected=false`), поэтому lease обязателен. `main`, `dev`, ветка этой сдачи и живые рабочие ветки не удалялись.

## 1. Сдвиг базы во время аудита

| Момент | `origin/dev` | `origin/work/candidate-audit-20261110` | Комментарий |
|---|---|---|---|
| START (8f5f682) | `8f5f682a45b2c95e5705086c3e1392bd8e3e3ace` | `5d73dc2e83e0f7c9f77d46a1829b19ff5555d312` | база выдачи |
| во время аудита | `83b4940d31b0ddd40321848b3b51fc356a7e9104` | `8eb347b664f172d5e0d1ed75d53ac8730231ef61` | PR #17, docs-only: запись сообщённого старта DSH-07/r2 |

`git log 8f5f682..origin/dev` = 2 docs-коммита (`8eb347b`, merge `83b4940`), 0 изменений кода/архитектуры. START_SHA остаётся `8f5f682`; delta учтена явно, r2 не расширена.

## 2. Таблица 14 кандидатов

Статус на fresh `ls-remote` 11.11.2026; «0 уникальных» = `git rev-list --count origin/dev..<sha>` = 0 и `git diff --name-only origin/dev...<sha>` пуст.

| Ref | Fresh HEAD | Ожидался | В dev | Уникальных | PR/потребитель | Судьба |
|---|---|---|---|---|---|---|
| `arch/continuity-process-20261110` | d3d24a02 | d3d24a02 | да | 0 | PR #2 MERGED | удалён |
| `arch/dsh06-review-and-executor-proposal-20261110` | e4087564 | e4087564 | да | 0 | PR #5 MERGED | удалён |
| `arch/executor-switching-review-20261110` | 8dc993c8 | 8dc993c8 | да | 0 | PR #4 MERGED | удалён |
| `arch/protocol-independent-bindings-20261110` | bf46ceab | bf46ceab | да | 0 | PR #6 MERGED | удалён |
| `architect/close-dsh06-20261110` | 7d05bf79 | 7d05bf79 | да | 0 | PR #8 MERGED | удалён |
| `architect/system-understanding-20261110` | b086bb95 | b086bb95 | да | 0 | PR #7/#10/#12 MERGED; в main только из-за отставания main | удалён |
| `codex/context-integrity` | a32fb1eb | a32fb1eb | да | 0 | PR #1 MERGED | удалён |
| `codex/functional-proposal` | b4b734c4 | b4b734c4 | да | 0 | вошёл в dev через PR #14/#15 | удалён |
| `dsh/ci-and-return-20261110` | 3023bc22 | 3023bc22 | да | 0 | PR #3 MERGED | удалён |
| `dsh/cleanup-handoff-20261109` | 14cae598 | 14cae598 | да | 0 | вошёл в dev | удалён |
| `dsh/detach-dsh-20261110` | b7fc9763 | b7fc9763 | да | 0 | вошёл в dev | удалён |
| `dsh/parallel-prep-20261109` | e8ce15cb | e8ce15cb | нет | 2 commits / 3 files | специальный случай | удалён после сверки blobs |
| `dsh/prepare-dev-20261110` | c60f7d2e | c60f7d2e | да | 0 | PR DSH-05 MERGED | удалён |
| `work/candidate-audit-20261110` | 8eb347b6 | 5d73dc2e (на старте) | да | 0 | PR #17 MERGED, но живая ветка публикации архитектора | **сохранён** |

## 3. Специальный `dsh/parallel-prep`

- HEAD `e8ce15cba208d0d766c0be7e1aad4d2667d9e113`, 2 commits, 3 added files (+343): `reports/dsh-parallel-prep-20261109/RESULT.md`, `evidence/A-python-checks.md`, `evidence/B-cleanup-checks.md`.
- Git blobs ровно совпали с заданием: `799c9c211059776e9a7e9ddac7a3702daad2303f`, `f0c49a1d9981716900aae6405b43cefa16e2f7ef`, `d554bd2caa2d9aab247575c8999ee5a1a3e83ed7`.
- Локальные копии в `dsh-01-prep\report\` и `archive-build\...` имеют те же git-blob SHA; их SHA256: `9af17b3d…`, `46de4485…`, `b3a4ec0a…`.
- ZIP `27c01336…` на диске не найден, но сохранность достаточна: ref не двигался, три blob-адреса совпали, содержимое есть в двух локальных копиях. Поэтому ref удалён; отдельный защищённый остаток не требуется.

## 4. Результат

До: 16 heads (14 кандидатов + `dev` + `main`). После: **на origin** 3 heads — `dev` (83b4940), `main` (56a0336), `work/candidate-audit-20261110` (8eb347b). Удалено 13 старых refs; `work/candidate-audit` сохранён как живая ветка архитектора/публикации, не как старый остаток. Локальный clone может ещё хранить старые tracking heads удалённых веток — это не remote и не воскрешает их без `push --all`; не считать их остатком. Ни один удалённый ref не содержал уникального непринятого материала; специальный случай закрыт сверкой blobs.
