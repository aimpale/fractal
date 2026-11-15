<!-- GENERATED from repo/project.json; edit canonical data, then run python tools/project_truth.py --write. Check: python tools/project_truth.py --check. -->

# Текущий ход Fractal

[Каноническая запись](project.json) · [Проект](PROJECT.md) · `dev/DEBTS.md` · `dev/sol/PLAN-architecture-20261114.md` · `dev/sol/architecture-plan-20261114/COVERAGE.md`

Актуально: 2026-11-16.

Архитектурная работа идёт через Astra в одном окне. Astra max исследует историю/Python-память, её Sol max — нынешний код; отдельный Sol6.1 max сравнивает полученную сдачу Grok Bot по GUI/native. Grok CLI и внешний Grok Bot различены. Продуктовые изменения и переход старой бумаги ещё не выполнены.

| Поле | Состояние |
|---|---|
| Активное поручение | [Текущее поручение](tasks/SOL-PROJECT-TRUTH-20261114.md) |
| Main | `cf70bf4adfde6e465b5330455da9cbb9477ba251` |
| Cargo ledger | `dev/sol/p1p2-20261114/CARGO-LEASE.json` |

Передача: **PARALLEL_MEMORY_AND_GUI_RESEARCH_RUNNING**. One primary Astra communication window; current execution/review subagents use requested Sol6.1 max.; Memory origin/Python history and current code have separate owners; GUI/native delivered pool has another Sol max owner.; Grok CLI may be used within assignments; Grok Bot is external via user.; Research results, architecture and document-consumer cutover are not yet accepted; context settings unchanged.

Принятая техническая база: `ROOT-ACCEPT-ENTRY-RENDERER-20261115`. Исторические scoped-приёмки (13) и их пределы сохранены в `dev/sol/architecture-plan-20261114/COVERAGE.md`. Они не заменяют текущие долги и не означают закрытия P1/P2.

Записанное P1/P2 основание: **обязательный выход ещё не принят**. Exact-scope промежуточная приёмка остаётся применимой только к названному consumer; она не равна whole-phase closure.

Охват первички: Исходный текст/изображение и исторические сопоставления сохранены. Новый аудит нашёл пропуск полноты native-пути и устаревшие текущие статусы; прежняя проверка трассировки не доказывает нынешнюю смысловую полноту.

Полнота истории: **unknown**. Не исследовано: Полный исторический корпус, все прежние переписки и полнота происхождения всех старых норм не переаттестованы; 1756 записей каталога — origins/варианты, а не новые принятые нормы. Protected auth/history/live homes не читались..

Поставка DEL-CLI-CORRECTION: prepared_verified_internal_increment_not_final_user_trial; source `b71f9526ada0e2bf4425616a0101ccf859ae7ac4`.

Пакет: dev/window-prototype/recovery-20261115-cli-outcome; ярлык: —; home: C:/Users/admin/AppData/Local/Fractal/Corrected-20261115.

Evidence: E-CLI-CORRECTED-PACKAGE. Предел: Internal useful correction; complete P1/P2 and the final user-trial route remain the active goal. Prepared shortcut is not published to Desktop..

### Следующие действия

- Принять адресные результаты истории/кода памяти и сравнения GUI/native; существенные выводы сверить с основаниями.
- Совместно подготовить чистые архитектурные требования/сценарии/развилки/критерии и достаточный контракт для параллельного GUI-каркаса.
- По согласованному результату выполнить переход документов/машинных потребителей, затем уточнять методику разработки по архитектуре.

### Параллельно

- Astra max: Python/origin/history memory; её Sol max: current memory code/proofs.
- Отдельный Sol6.1 max: GUI/native candidates; не дублирует память.

### Права и сохранность

- Рабочий корень C:/Users/admin/fractal, локальный Git repo. Desktop/не удалять сохраняется полностью; C:/fc — источник, не новая live-установка. Намеренно удалённые прежние media не восстанавливать. ~/.codex, .codex-arch, native auth/history и живые пользовательские homes/данные закрыты для обычного чтения/правки и не QA fixtures; чужое окно/процесс не останавливать ради проверки. Точечная разрешённая настройка context не разрешает исследовать закрытую историю. Dev — разработка; main требует отдельного «да» Юрия на exact проверенный commit. GitHub Fractal/относящуюся первичку можно читать доступными средствами; новые аккаунты/remotes не подключать, refs/PR/settings/данные не менять и не публиковать без конкретного разрешения. Разрешение на план не approval будущего выпуска.
- У каждого authoritative mutable состояния один согласованный writer; native stdin/binding имеет одного владельца. Параллельные фронты разделяют territory/права. Один совместимый Rust target имеет одного Cargo writer по действующему ledger. Повторные caches/copies сохраняются только для конкретного живого consumer с событием окончания; queued/diagnostic/snapshot производные имеют lineage.

## Текущие фронты

| Фронт | Статус / владелец | Source / кандидат | Объём и запрос | Evidence / долги |
|---|---|---|---|---|
| WS-MEMORY-ARCHITECTURE-20261116: История и преемственность памяти | running_read_only_research; /root/memory_history_architecture_20261116 | read-only; separate own report territories; base `e285b89ee6280e2bb5c559a006e9778ba71ed318`; candidate `—` | Astra max old Python/origin/history plus its Sol max current-code helper<br>Complete assigned scoped research, preserve evidence limits, submit to Root; no product edits. | E-MEMORY-AND-GUI-RESEARCH-ASSIGNED-20261116; — |
| WS-GUI-NATIVE-COMPARISON-20261116: Сравнение GUI/native-кандидатов | running_read_only_research; /root/gui_native_candidates_review_20261116 | read-only; separate own report territories; base `e285b89ee6280e2bb5c559a006e9778ba71ed318`; candidate `—` | Sol6.1 max addressed comparison of delivered candidate pool<br>Complete assigned scoped research, preserve evidence limits, submit to Root; no product edits. | E-MEMORY-AND-GUI-RESEARCH-ASSIGNED-20261116; — |
