# Физическая уборка Windows — до/после и сохранность

Дата: 11.11.2026. Разрешённые корни: §4.2 DSH-07/r2. Действия выполнялись одним владельцем после проверки потребителя и сохранности; не broad wipe. Скрипт: `dev/dsh07/cleanup.ps1`; сырые снимки до/после — `dev/dsh07/cleanup-before.json`, `cleanup-after.json`.

## 1. Контрольная точка защиты

`C:\Users\admin\fractal\control-dsh05\working-20261110` — **полностью сохранён**, 11 файлов / 40 117 байт, включая 7 приватных файлов `dsdev/` и `restore-working.ps1`, `expected-SHA256.txt`, `README.md`, `SHA256SUMS.txt`.

- Манифест: 7/7 SHA256 совпали **до** и **после**.
- Приватный архив `C:\Users\admin\fractal-archive\fractal-preserved-20261109.zip`: 384 381 577 байт, SHA256 `e177a0dc296b2be5551ffb81edf48568b5f8a3e61753876496656e10b7d6b6f1`; **не изменён** (тот же hash до/после).
- `C:\dsdev`, текущая рабочая копия `C:\Users\admin\fractal-work\fractal`, live dsh/сессии/креды — не трогались.

## 2. `control-dsh04`

| | До | После |
|---|---:|---:|
| Файлов | 41 | 12 |
| Байт | 843 505 | 122 520 |

Удалено: `diff/`, `originals/`, `originals-relocated/`, `proposed/`, `desktop.prop.pyc`, `dup-logs.json`, `make_patch.py`, `MANIFEST.v1.sha256`, `pack_submission.py`, `rebuild_archive.py`, `restore.ps1`, `save_dup_logs.py`, `scan_dup_logs.py`, `SHA256SUMS.txt`.

Сохранность/потребитель:
- 6 diff-файлов из `diff/` побайтово совпали с `reports/dsh-detach-20261110/diff/*` в commit `c60f7d2`; `restore.ps1` совпал с `reports/dsh-ready-20261110/restore/restore.ps1`; `SHA256SUMS.txt` — с `reports/dsh-detach-20261110/hashes/before.txt`.
- `originals/`/`proposed/` — промежуточные конфиги DSH-04; актуальная точка возврата — защищённый `working-20261110` (DSH-05/06), а старый restore сам относился к состоянию «до отвязки» и ссылается на удалённые пути.
- Живые `C:\dsdev\*` и сессии dsh не содержат ссылок на `control-dsh0[456]` (проверено grep).
- **Оставлен точный остаток**: `control-dsh04\topstickies-return\` (12 файлов / 122 520 байт). Это возврат удалённого приложения TopStickies; f12 установил, что он **побайтово совпадает** с `topstickies-return` в приватном архиве. Это не уникальная копия, а удобный пользовательский остаток; удалять текст заметок без отдельного подтверждения не стал.

## 3. `control-dsh05`

| | До | После |
|---|---:|---:|
| Файлов | 25 | 39 (включая перенесённый `r5-dsh05-inv`) |
| Байт | 76 972 396 | 3 417 964 |

Удалено: `backup/` (старые bak dsdev), `bundles/` (3 git bundle), `build_archive_v3.py`, `CHECKPOINT.md`, `MANIFEST.v2.sha256`, `next-scope.md`, `rebuild_archive_v3.py`, `stage_v3.py`.

Проверка уникальности bundle перед удалением: все три присутствуют в защищённом приватном архиве байт-в-байт:
- `git/fractalcode-dev.bundle` — 6 957 489 B, SHA256 `c3f38066742869783b764ec6e5b77b8249ab05e6fdc4e19e1fa3cbf25205cc02`;
- `git/fractalcode.bundle` — 6 098 903 B, SHA256 `c0e6d43e83e91fcf8a6d37da9b6eabdbde5e69190de12d1e725ab89bc123d9e7`;
- `git/fractalrefactor.bundle` — 63 281 040 B, SHA256 `ca2edb60455e988bdf358d1191e3b79039f717161363abf7b91d2a24a8ee900f`.
`added-v3.tsv` содержит первые два (`fractalcode-dev`, `fractalrefactor`); `fractalcode.bundle` в нём отсутствует, но подтверждён в архиве по имени/размеру/SHA (f12). Дублировать архив не стал.

`%TEMP%\dsh05-inv` (27 файлов / 3 365 034 B) — R5-первичка (`covered-by-hash.tsv`, `zipcov.tsv`, `manifest.tsv`, `git-inventory.txt` и др.). Перенесён целиком в `control-dsh05\r5-dsh05-inv\` как durable-остаток; TEMP очищен. Содержимое сохранено, 27/27 SHA+размеры сверены после переноса (f12). Оговорка: `r5_verify.py:25` жёстко использует `%TEMP%\dsh05-inv`, поэтому после переноса скрипт не воспроизводим без junction/копии; это исторический скрипт, а не текущий инструмент. Для повторного прогона создать `%TEMP%\dsh05-inv` как junction на `control-dsh05\r5-dsh05-inv`; данные не потеряны.

**Оставлены:** `working-20261110\` (защищён), `added-v3.tsv` (12 813 B — манифест R5), `r5-dsh05-inv\` (27 файлов / 3 365 034 B).

## 4. `control-dsh06`

| | До | После |
|---|---:|---:|
| Файлов | 13 | 2 |
| Байт | 51 507 | 8 819 |

Удалено: `CHECKPOINT.md`, `lifecycle-observer.log`, `lifecycle-summary.txt`, `observer-diag.log`, `observer.ps1`, `repo-check-active-tests.log`, `repo-check-tests.log`, `restore-tests.log`, `test-repo-check-active.py`, `test-repo-check.py`, `test-restore.ps1`.

**Оставлены** `r5-evidence.txt` и `r5_verify.py` — R5-первичка (251/251 SHA, 89/89 копий, 1827/1827 CRC-строк; предел: SHA удалённого оригинала из CRC не восстанавливается). Старый observer не запускался. Материал текущей сессии не затронут. `r5_verify.py` не запускался после переноса; его жёсткий `%TEMP%`-путь назван выше как ограничение, данные — в `r5-dsh05-inv`.

## 5. Итог

- Все три корня приведены к поимённому остатку; broad wipe не выполнялся.
- Защищённый baseline и приватный архив проверены до/после по байтам.
- R5-инвентарь и R5-evidence сохранены один раз; TopStickies — дубль приватного архива, оставлен как удобный остаток, не как «уникальное».
- Временные артефакты этой работы (`dev/dsh07/*`: corpus, inventory, fork-reports, refs, cleanup-*.json, scripts) **удалены до сдачи**; в Git остаются только компактные evidence.
