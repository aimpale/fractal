# Итоговая приёмка DSH-06 — 10.11.2026

**DSH-06, редакция2, принята. Оба адресных возврата закрыты; PR #3 интегрирован в dev.** Проверенный кандидат **3023bc229dc5cdc36b014a01315787adc20e51ea**, база29edaf7f51c7197fb7ce4041977e326db5838a8d; merge PR #3 **b58458e39a25cedc26a5ecbf98d3a1d9f304a955**. Проверка разовая по новому сообщению пользователя; мониторинг выключен.

[Выданная редакция2](https://github.com/aimpale/fractal/blob/aaae835bfa412481fcf5a2123732055eb56baa90/tasks/DSH-06-ci-and-return.md) не менялась. История возвратов: [0f9a6bd](https://github.com/aimpale/fractal/blob/0f9a6bd7e545491d813d2eeccfb84ed512b353ea/reports/dsh-ci-return-20261110/REVIEW.md), [29edaf7](https://github.com/aimpale/fractal/blob/29edaf7f51c7197fb7ce4041977e326db5838a8d/reports/dsh-ci-return-20261110/REVIEW.md). [RESULT](https://github.com/aimpale/fractal/blob/3023bc229dc5cdc36b014a01315787adc20e51ea/reports/dsh-ci-return-20261110/RESULT.md), [PR #3](https://github.com/aimpale/fractal/pull/3).

## Последний остаток закрыт

| Обещание | Независимое основание |
|---|---|
| Explicit active/none | Одна строка NEXT; missing/duplicate/unrecognized отказывают; none допускает штатное отсутствие поручения |
| История не активна | None+pinned-history без local task проходит; пустой/сломанный frozen task игнорируется; pinned URL в самом active field отказывает |
| Active проверяется | Plain/backtick/local Markdown-link формы проверены; missing/empty/whitespace и broken relative links/anchors дают exit1 |
| Прежние guards | AST bodies check_links/check_required/check_hashes/check_workflow_files/main совпали с7d10; guard не вырезан |
| Read-only | 79/79Gitblobs exactcandidate сверены; временные проверяемые копии и source snapshot до/после неизменны |

Независимо пройдены [16 случаев декларации](checker-declaration-cases.json) и [19 full CLI случаев](checker-cli-cases.json), Linux/Python3.12.14. Baseline: exit0,12active docs/116links/12anchors/35hashes. Это проверка формального инструмента, не runtime продукта/Windows.

## CI и сведение

[Run42864226016](https://github.com/aimpale/fractal/actions/runs/42864226016): completed/success, head3023bc2, job129998126435 — GitHub-hosted Ubuntu, python3 tools/repo_check.py, тот же baseline. Checkout **60132f8c3bc316498480ecdd4d693d522e1bcb86** — synthetic merge родителей29edaf7/3023bc2; tree **433e366df9ac08aecec77e2bca7ac0454782d6e2** совпадает с кандидатом.

Сведение3e2c0f65394b4fe89d68ecd146565b800f4e1571 сохранило15выбранных blobs относительно29ed, включая все8файлов обзора системы, CONTEXT/MIGRATION/RECON/SOURCES/OBLIGATIONS и прежнюю приёмку. O07/пауза и O09/proto-гипотеза сохранены, ARCH-01 не возвращён; NEXT не самопринимал сдачу. R4-приложение аддитивно и ограничено своим предметом.

После принятия NEXT переводится в `нет`, local task выводится из текущего дерева, issued/history остаются pinned. Этот нормальный закрытый состав проходит тот же formal check; снятие указателя не создаёт нового поручения.

## Сохранённые пределы

- **R1/R2:** hidden-extra/Verify/независимый семифайловый manifest и launcher hash приняты по прежним17/17 Windows-копиям исполнителя. В последней правке эти файлы не менялись; Windows не повторялся.
- **R3:** прежние сведения о реальном закрытии/relay/новом запускеPython315 и smoke приняты; прямого наблюдения Windows архитектором нет.
- **R4:** A0/A1/A2 — ограниченная гипотеза памяти/применимости, не общий гейт. Context7/очистка/продуктовые права не переоткрываются.
- **R5:** сохранённый SHA/копии/CRC объём принят с пределом: SHA256 удалённого исходника из CRC32 не восстановлен. Это граница доказательства, не незакрытое поручение.
- **CI/права:** PR/push formal механика принята; manual workflow_dispatch и rulesets не испытывались/не настраивались этим разбором. Публикация workflow в стабильной ветке не равна выполненному manual run.
- **Checkpoint:** обновлён на3023bc2 с фактическим выводом и чистым деревом по сообщению исполнителя; прямого чтения Windows-файла нет. Новая документная правка не назначает отдельную синхронизацию среды.

## Следующий шаг

Подготовительный этап закрыт. Архитектор обосновывает ограниченную конструкцию по [целостной модели](https://github.com/aimpale/fractal/blob/cef620a0f481a769301914f40db57bfdedaae911/reports/system-understanding-20261110/REVIEW.md) и [PROPOSAL](../../PROPOSAL.md). Поддержанная сменяемость dsh/Grok сохраняется, транспорт не выбран. Следующая продуктовая выдача ещё не опубликована. Продуктовый код и Windows — локальный dsh, ручная передача; мониторинг выключен.
