<!-- GENERATED from repo/project.json; edit canonical data, then run python tools/project_truth.py --write. Check: python tools/project_truth.py --check. -->

# Текущий ход Fractal

[Каноническая запись](project.json) · [Проект](PROJECT.md) · `dev/DEBTS.md` · `dev/sol/PLAN-architecture-20261114.md` · `dev/sol/architecture-plan-20261114/COVERAGE.md`

Актуально: 2026-11-15.

Методика остаётся кандидатом. Предложена внешняя разведка механизмов разработки до окончательного вердикта; бриф редакции2 подготовлен, но не выдан. EGM/Goldfish0.1.1 оценён по содержимому: польза на наших задачах ещё не измерена, workflow не запускался, удаления нет. Архитектурные требования, внедрение, P1/P2 и пользовательская проба остаются открытыми.

| Поле | Состояние |
|---|---|
| Активное поручение | [Текущее поручение](tasks/SOL-PROJECT-TRUTH-20261114.md) |
| Main | `cf70bf4adfde6e465b5330455da9cbb9477ba251` |
| Cargo ledger | `dev/sol/p1p2-20261114/CARGO-LEASE.json` |

Передача: **METHOD_RECON_PROPOSED_CANDIDATE_OPEN**. Бриф внешней разведки редакции2 подготовлен, но Grok не запускался; решение о Goldfish ждёт доказательств пользы.; Методические направления предварительно приняты; окончательный вердикт и внедрение ещё не состоялись.; Пользователь запросил архитектуру толькоUltra, владельцев Codex-зонmax и Grok/DSHmaximum; effective не выводится из записи запроса.; Архив/исключение прежних инвариантов и общий автоматический контроль устаревших брифов ещё не внедрены.; Кандидат907 не принят, P1/P2 и финальная пользовательская проба открыты.

Принятая техническая база: `ROOT-ACCEPT-ENTRY-RENDERER-20261115`. Исторические scoped-приёмки (13) и их пределы сохранены в `dev/sol/architecture-plan-20261114/COVERAGE.md`. Они не заменяют текущие долги и не означают закрытия P1/P2.

Записанное P1/P2 основание: **обязательный выход ещё не принят**. Exact-scope промежуточная приёмка остаётся применимой только к названному consumer; она не равна whole-phase closure.

Охват первички: Исходный текст/изображение и исторические сопоставления сохранены. Новый аудит нашёл пропуск полноты native-пути и устаревшие текущие статусы; прежняя проверка трассировки не доказывает нынешнюю смысловую полноту.

Полнота истории: **unknown**. Не исследовано: Полный исторический корпус, все прежние переписки и полнота происхождения всех старых норм не переаттестованы; 1756 записей каталога — origins/варианты, а не новые принятые нормы. Protected auth/history/live homes не читались..

Поставка DEL-CLI-CORRECTION: prepared_verified_internal_increment_not_final_user_trial; source `b71f9526ada0e2bf4425616a0101ccf859ae7ac4`.

Пакет: dev/window-prototype/recovery-20261115-cli-outcome; ярлык: —; home: C:/Users/admin/AppData/Local/Fractal/Corrected-20261115.

Evidence: E-CLI-CORRECTED-PACKAGE. Предел: Internal useful correction; complete P1/P2 and the final user-trial route remain the active goal. Prepared shortcut is not published to Desktop..

### Следующие действия

- Предлагаемый ближайший шаг: получить внешнюю разведку по брифу редакции2, оценить механизмы/инструменты и Goldfish, при необходимости проверить решающие гипотезы; затем окончательно согласовать затронутый свод методики.
- Совместно разобрать гипотезы/развилки, определить архитектурные требования, сценарии и критерии приёмки; существенные варианты предъявлять с рекомендацией и последствиями.
- По достаточности входа выделить GUI-прототип в сайд-работу; затем выполнить согласованный переход проектных входов/архив и зависимую реализацию.

### Параллельно

- Подготовленный внешний бриф инструментов можно выдать отдельно; он ещё не запущен. GUI-каркас ждёт достаточного согласованного входа. Общие mutable records остаются у Root.

### Права и сохранность

- Рабочий корень C:/Users/admin/fractal, локальный Git repo. Desktop/не удалять сохраняется полностью; C:/fc — источник, не новая live-установка. Намеренно удалённые прежние media не восстанавливать. ~/.codex, .codex-arch, native auth/history и живые пользовательские homes/данные закрыты для обычного чтения/правки и не QA fixtures; чужое окно/процесс не останавливать ради проверки. Точечная разрешённая настройка context не разрешает исследовать закрытую историю. Dev — разработка; main требует отдельного «да» Юрия на exact проверенный commit. GitHub Fractal/относящуюся первичку можно читать доступными средствами; новые аккаунты/remotes не подключать, refs/PR/settings/данные не менять и не публиковать без конкретного разрешения. Разрешение на план не approval будущего выпуска.
- У каждого authoritative mutable состояния один согласованный writer; native stdin/binding имеет одного владельца. Параллельные фронты разделяют territory/права. Один совместимый Rust target имеет одного Cargo writer по действующему ledger. Повторные caches/copies сохраняются только для конкретного живого consumer с событием окончания; queued/diagnostic/snapshot производные имеют lineage.

## Текущие фронты

| Фронт | Статус / владелец | Source / кандидат | Объём и запрос | Evidence / долги |
|---|---|---|---|---|
| WS-METHOD-DISCUSSION: Совместное согласование методики и следующего архитектурного входа | candidate_revised; external_recon_recommended; brief_not_issued; Root with user | dev; base `5b2a4ac6993b70fc873c489adbb8ed1c7fe0b9a7`; candidate `—` | Discussion documents and accurate current-state pointers only; no proposed-method implementation<br>Reconcile compact candidate, then jointly define architecture requirements/criteria/forks before agreed project transition. | E-METHOD-DISCUSSION-CANDIDATE-20261115; E-METHOD-RECON-ADDENDUM-20261115; — |
