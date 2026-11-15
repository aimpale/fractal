<!-- GENERATED from repo/project.json; edit canonical data, then run python tools/project_truth.py --write. Check: python tools/project_truth.py --check. -->

# Зависимости Fractal

[Каноническая запись](project.json) · [Проект](PROJECT.md) · `dev/DEBTS.md` · `dev/sol/PLAN-architecture-20261114.md` · `dev/sol/architecture-plan-20261114/COVERAGE.md`

## D01

Источник: прямое решение Юрия

Потребители: [PRODUCT](PRODUCT.md), [method](method/README.md), [AGENTS](AGENTS.md), [NEXT](NEXT.md), относящееся задание и приёмка

Условие: Sol / новое решение или обнаруженное противоречие

Проверка: Смысл, права и текущие указатели согласованы; прежняя редакция историческая

Требования: C01; H09

Текущее evidence: E-BOUNDED-MXC; E-CURRENT-RECONCILIATION-20261115; E-DELEGATION; E-FINAL-COLD-CONTINUATION; E-PLAN; E-TRUTH; E-TRUTH-INDEPENDENT; ROOT-ACCEPT-COLD-TRUTH-20261115

## D02

Источник: [основа продукта](PRODUCT.md)

Потребители: [README](README.md), [память](MEMORY.md), [каталог](design/README.md), [NEXT](NEXT.md), [AGENTS](AGENTS.md), [Sol](method/sol.md), проектирование памяти и окна, критерии реализации

Условие: Sol / изменение полезного исхода или границы

Проверка: Сохранены относящиеся требования, отрицательные случаи и признаки результата; неутверждённое не стало обязательным

Требования: C05; C23

Текущее evidence: E-BASE-TECH; E-LATEST-USER-OBSERVATIONS; E-P4

## D03

Источник: [общая методика](method/README.md)

Потребители: [README](README.md), [AGENTS](AGENTS.md), [функции](PARTICIPANTS.md), [этот реестр](DEPENDENCIES.md), [source-маршруты](SOURCES.md), [сдача](method/submission.md), [интеграция](method/local-acceptance.md), [Sol](method/sol.md), задания и проверки

Условие: Sol / изменение процесса

Проверка: Вход, самостоятельность, полномочия, приёмка, передача и гигиена согласованы

Требования: H07; H08; H09

Текущее evidence: E-BOUNDED-MXC; E-DELEGATION; E-HEADLESS-RUN; E-PLAN; E-TRUTH-INDEPENDENT

## D04

Источник: [функции](PARTICIPANTS.md) и [AGENTS](AGENTS.md)

Потребители: [NEXT](NEXT.md), [Sol](method/sol.md), конкретные задания и владение территориями

Условие: Sol / смена исполнителя, прав или среды

Проверка: Новый участник получает относящиеся цель, доступ и границы; права помощников не шире

Требования: H07

Текущее evidence: E-BOUNDED-MXC; E-DELEGATION; E-HEADLESS-RUN; E-PLAN

## D05

Источник: [интеграция](method/local-acceptance.md)

Потребители: [NEXT](NEXT.md), Git dev/main/candidate, индексы результата и приёмки

Условие: Интегратор / сдача, принятие, перенос или сбой

Проверка: Точный состав и ожидаемое состояние проверены; принятие отдельно от выпуска; main по конкретному решению

Требования: C04

Текущее evidence: E-PLAN

## D06

Источник: [сессии](method/session-policy.md)

Потребители: [Sol](method/sol.md), [NEXT](NEXT.md), передача контекста и контроль design

Условие: Sol / завершение хода, порог, автосжатие, новый участник

Проверка: Ход сохранён; правила перехода и существенное состояние не потеряны; закрытые хранилища не читаются

Требования: H06; H07

Текущее evidence: E-BOUNDED-MXC; E-DELEGATION; E-H06-FRESH-NATIVE-CONFIG; E-HEADLESS-RUN; E-P0-COMPACTIONDEFAULT; E-PLAN; ROOT-ACCEPT-DELIVERY-HYGIENE-CONTEXT-20261115

## D07

Источник: [каталог](design/README.md), [источники](SOURCES.md), [исторический перенос](MIGRATION-REVIEW.md), точные Git-исследования

Потребители: [PRODUCT](PRODUCT.md), [MEMORY](MEMORY.md), решения и относящиеся проверки

Условие: Sol / использование основания или новая первичка

Проверка: Источник имеет происхождение/версию/границу и статус; old corpus не канон и не нынешняя приёмка.

Требования: H08; C38

Текущее evidence: E-PLAN

## D08

Источник: технический checker [repo_check.py](tools/repo_check.py)

Потребители: Активные документы, [шаблон](method/submission.md), [NEXT](NEXT.md), действующее задание и [регрессии](tools/test_repo_check.py); дополнительная сверка dev/sol/verify-paper-20261112.py

Условие: Техническое исполнение; приёмка Sol / изменение маршрута или формальной нормы

Проверка: Локальные адреса и текущий вход проверяются. Закрытые выдачи сверяются по точному Git commit/path и SHA, полученные исследовательские брифы — по исходному ZIP. Физическая копия закрытого задания не обязательна; формальная проверка не заменяет смысловую

Требования: C01

Текущее evidence: E-BOUNDED-MXC; E-CURRENT-RECONCILIATION-20261115; E-DELEGATION; E-FINAL-COLD-CONTINUATION; E-PLAN; E-TRUTH; E-TRUTH-INDEPENDENT; ROOT-ACCEPT-COLD-TRUTH-20261115

## D09

Источник: [текущий ход](NEXT.md)

Потребители: [README](README.md), [AGENTS](AGENTS.md), холодный вход участников, действующее задание, [отложенное](OBLIGATIONS.md)

Условие: Sol / выдача, запуск, результат, приёмка, отмена

Проверка: Один актуальный адрес перечисляет действующие фронты, границы и писателей; состояние запуска подтверждено отдельно от выдачи

Требования: C01; C22

Текущее evidence: E-BOUNDED-MXC; E-CURRENT-RECONCILIATION-20261115; E-DELEGATION; E-FINAL-COLD-CONTINUATION; E-PLAN; E-TRUTH; E-TRUTH-INDEPENDENT; ROOT-ACCEPT-COLD-TRUTH-20261115

## D10

Источник: [отложенное](OBLIGATIONS.md)

Потребители: [NEXT](NEXT.md), план и относящиеся будущие задания

Условие: Названный владелец / наступление условия или отмена

Проверка: Зависимость имеет влияние и условие; закрытое убрано из активного маршрута

Требования: C01

Текущее evidence: E-BOUNDED-MXC; E-CURRENT-RECONCILIATION-20261115; E-DELEGATION; E-FINAL-COLD-CONTINUATION; E-PLAN; E-TRUTH; E-TRUTH-INDEPENDENT; ROOT-ACCEPT-COLD-TRUTH-20261115

## D11

Источник: [этот реестр](DEPENDENCIES.md)

Потребители: Любое изменяемое основание, потребитель, проверка и текущий указатель

Условие: Автор изменения и Sol / любая редакция

Проверка: Проверены входящие, исходящие и транзитивно затронутые связи; существенное незакрытое не объявлено готовым

Требования: C01; H09

Текущее evidence: E-BOUNDED-MXC; E-CURRENT-RECONCILIATION-20261115; E-DELEGATION; E-FINAL-COLD-CONTINUATION; E-PLAN; E-TRUTH; E-TRUTH-INDEPENDENT; ROOT-ACCEPT-COLD-TRUTH-20261115

## D12

Источник: [договор памяти](MEMORY.md)

Потребители: [mem](mem/README.md), mem/src/tests, execution memory consumer, host origin/session contexts, schema/guard/provenance/FTS/snapshots

Условие: Sol / capture/recall/rights/schema/подача/исправление/удаление

Проверка: Ordinary/coordinated origins, currentness/critical conditions, capture→revision→action→independent outcome и corrected/forgotten/restore lineage проверяются раздельно.

Требования: C23

Текущее evidence: E-P4

## D13

Источник: [окно](window/README.md) и execution owner

Потребители: GUI/common CLI, native adapters/catalogue/permissions/Stop, state/journal/control/mem, history projection

Условие: Sol / контракт/adapter/версия/права/проект/клиент

Проверка: Один владелец home и stdin. Команда адресует exact project/session/work/attempt/epoch; выбор viewer не меняет адресата. Request presend/dedup и Unknown не разрешают replay. Typed finite queues/pages/IO, late permission/Stop и origin проверяются по итоговому дереву

Требования: C08; C09; C14

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-COMBINED-R6; E-COMPOSER-RESTORED; E-HEADLESS-RUN; E-LATEST-USER-OBSERVATIONS; E-READONLY-NATIVE-VIOLATION

## D14

Источник: manifests/locks принятых Rust modules

Потребители: Release exe, source/tree/artifact manifests, Desktop shortcuts, явные runtime homes и rollback

Условие: Sol / сборка/поставка/совместимость

Проверка: Exact source/binary/package/home/shortcut связаны с приёмкой; candidate отдельно от delivery; rollback/user trial и install полнота явны.

Требования: C04; C35

Текущее evidence: E-PLAN

## D15

Источник: [договор представления](window/README.md#договор-для-следующей-редакции-дизайна)

Потребители: Slint feed/DTO/callbacks, window Rust projector, UI reference и реальные host facts

Условие: Sol / UI/projection/capability/поставка

Проверка: Production reader/history/callback state, не только статическая сценка; compositor controls остаются видимыми при unknown; current UX acceptance выводится из requirement/evidence records.

Требования: C10; C17

Текущее evidence: E-BASE-TECH; E-COMBINED-R6; E-COMPOSER-RESTORED; E-PLAN

## D16

Источник: [graph](graph/README.md)

Потребители: Source/policy snapshot, extractor/schema, Rust/Slint/manifest/docs/этот реестр, standalone CLI и производный index.db

Условие: Sol / bytes/policy/scope/rules/schema/reader change

Проверка: Graph index fresh не означает semantic completeness; foreign/future DB/WAL/private read сохраняются; standalone CLI отдельно от product consumer.

Требования: C24

Текущее evidence: E-GRAPH; E-PLAN

## D17

Источник: [обязанность гигиены](PRODUCT.md#гигиена-и-зависимости)

Потребители: [общий цикл](method/README.md#замкнутый-цикл-гигиены-и-зависимости), [Sol](method/sol.md), временные worktrees/build caches/test evidence, фактический диск и текущие consumers

Условие: Sol / закрытие, отмена, передача и существенный рост производных

Проверка: Первичка/свидетельство/кэш различены; повторное производное без действующего потребителя убрано. Оставленное имеет конкретную работу и событие очистки. Фактические объёмы/свободное место и сохранность проверены; ROOT «для воспроизводимости» не бессрочное исключение

Требования: C02; C34

Текущее evidence: E-CURRENT-RECONCILIATION-20261115; E-CURRENT-TARGET-RETIREMENT; E-HEADLESS-RUN; E-HYGIENE; ROOT-ACCEPT-DELIVERY-HYGIENE-CONTEXT-20261115

## D18

Источник: native Codex profile override

Потребители: --codex-home/FRACTAL_CODEX_HOME → host child configuration → CODEX_HOME только Codex child; launch manifest

Условие: Sol / launch/profile/environment change

Проверка: Override profile только Codex child, не parent/Grok/dsh; auth/profile не читаются оператором; requested/effective/unknown и непроверенный auth failure честны.

Требования: C05; C14

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-COMBINED-R6; E-COMPOSER-RESTORED; E-LATEST-USER-OBSERVATIONS; E-READONLY-NATIVE-VIOLATION

## D19

Источник: [разрешённый фон](PRODUCT.md#пользовательский-результат)

Потребители: Execution host/Jobs/leases/IPC clients, viewer detach/reattach, stop/revoke/deadline/crash

Условие: Sol / lifetime/recovery/ownership change

Проверка: Viewer detach не cancellation/active deadline; idle cleanup отдельно; correlated unknown не replay; I-LIFETIME соблюдён.

Требования: C08; C09

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-COMBINED-R6; E-COMPOSER-RESTORED; E-HEADLESS-RUN

## D20

Источник: завершённая оценка Relax

Потребители: [AGENTS](AGENTS.md), [SOURCES](SOURCES.md), dev/sol/relax-study-20261112 и D23

Условие: Sol / новая относящаяся первичка

Проверка: Bounded diagnostic принцип и полезный исход проверяются по фактической версии; прежний отказ не открывает закрытый scope автоматически.

Требования: C27

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-DOCTOR

## D21

Источник: [control](control/README.md), общий вход и frozen grants

Потребители: Execution WorkRequest/bridge/store/native binding/reflex/outbox, window work facts, memory origin

Условие: Sol / assign/task/rights/result/return/attempt/cancel/issue correlation

Проверка: Typed supplied route/config/criteria до Issue; frozen session/provider/grant; exact child writer; durable result/outbox/possibly-sent; truthful admitted mode; unsupported pair отказан до эффекта.

Требования: C18; C19; C20; C21

Текущее evidence: E-BASE-TECH; E-P3

## D22

Источник: исследование полного замысла памяти

Потребители: [MEMORY](MEMORY.md), [каталог](design/README.md), [источники](SOURCES.md), dev/sol/memory-architecture-20261112, D12/D21 и будущие приращения

Условие: Отдельная Sol исследовательская функция / новая первичка или существенная связь с текущим MVP

Проверка: Исследование полного замысла памяти не внедрение гипотез; родственный native consumer/negative/correction/transfer имеют свои пределы.

Требования: C23

Текущее evidence: E-P4

## D23

Источник: доведение системной диагностики

Потребители: window backend/main/diagnostics, native протокол и UI process surface, safe snapshot; dev/sol/diagnostics-grok-20261112

Условие: Sol/Grok CLI техническое исполнение / candidate/очередь/I/O/liveness/attribution change

Проверка: Protocol IO не теряется ради diagnostic tail; stderrEOF не native смерть; async snapshot/late/Stop/queue и реальные причины имеют точные идентичности.

Требования: C27; C09

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-COMBINED-R6; E-COMPOSER-RESTORED; E-DOCTOR; E-HEADLESS-RUN

## D24

Источник: [общий вход и доставка](PRODUCT.md#общий-вход-и-доставка)

Потребители: [методика](method/README.md#доставка-и-полномочия), [инструменты](tools/README.md), [текущий ход](NEXT.md), future control/window/memory consumers

Условие: Sol / смена входа, источника, версии, адресата или origin

Проверка: Dev export не product reader; пакет/ACK не применение; native rules реально влияют на action и обновление/изоляция подтверждаются по scope.

Требования: C05; C20

Текущее evidence: E-BASE-TECH; E-LATEST-USER-OBSERVATIONS; E-P3

## D25

Источник: полный цикл кэшей и отказы среды

Потребители: D17, [гигиена](method/README.md#замкнутый-цикл-гигиены-и-зависимости), dev/sol/CACHE-retirement-result-20261113.json и incident

Условие: Sol / reuse/устаревание/окончание consumer/отказ/рост

Проверка: Не повторять закрытый schema delete. Новый cache имеет current consumer/ключ/лимит/owner/окончание, после consumer измерить actual cleanup. Прежняя неизвестная причина refusal не устанавливается новой догадкой.

Требования: C02; C34

Текущее evidence: E-CURRENT-RECONCILIATION-20261115; E-CURRENT-TARGET-RETIREMENT; E-HEADLESS-RUN; E-HYGIENE; ROOT-ACCEPT-DELIVERY-HYGIENE-CONTEXT-20261115

## D26

Источник: UI/recovery recon входы

Потребители: [источники](SOURCES.md), D15/D21/D24, dev/sol/native-recon-20261113 и ui-reference-20261113

Условие: Sol / новая сдача/первичка/решение Юрия

Проверка: Получение reference/recon отдельно от usability/runtime; negative history/RPC error не разрешают retry unknown; original composer preserved.

Требования: C08; C17

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-COMBINED-R6; E-COMPOSER-RESTORED; E-HEADLESS-RUN; E-PLAN

## D27

Источник: [dev tooling](tools/README.md)

Потребители: handoff/repo_check/tests, docs/task/module/anchor/hash readers, packets/retention и cold handoff

Условие: Sol / schema/reader/path/source/Git/limits/exception

Проверка: Path/handle identity до content; protected/reparse/hardlink refusal; verify export не reader ACK/применение/acceptance; error evidence сохраняется безопасно.

Требования: C01; C05

Текущее evidence: E-BASE-TECH; E-BOUNDED-MXC; E-CURRENT-RECONCILIATION-20261115; E-DELEGATION; E-FINAL-COLD-CONTINUATION; E-LATEST-USER-OBSERVATIONS; E-PLAN; E-TRUTH; E-TRUTH-INDEPENDENT; ROOT-ACCEPT-COLD-TRUTH-20261115

## D28

Источник: План14.11 и ответы пользователя

Потребители: NEXT/AGENTS/PARTICIPANTS/OBLIGATIONS/SOURCES/method, будущие P0–P12 consumers и поставки; dev/sol/PLAN-architecture-20261114.md

Условие: Sol / новое решение/изменение контракта/этапа/зависимости

Проверка: Source→ID/criterion→real producer/consumer→exact accepted scope/evidence/delivery→debt; plan не whole-phase completion.

Требования: C01; C02; C03; C04; C05; C06; C07; C08; C09; C10; C11; C12; C13; C14; C15; C16; C17; C18; C19; C20; C21; C22; C23; C24; C25; C26; C27; C28; C29; C30; C31; C32; C33; C34; C35; C36; C37; C38; C39; H01; H02; H03; H04; H05; H06; H07; H08; H09; H10

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-BOUNDED-MXC; E-COMBINED-R6; E-COMPOSER-RESTORED; E-CURRENT-RECONCILIATION-20261115; E-CURRENT-TARGET-RETIREMENT; E-DELEGATION; E-DOCTOR; E-FINAL-COLD-CONTINUATION; E-GRAPH; E-H06-FRESH-NATIVE-CONFIG; E-HEADLESS-RUN; E-HYGIENE; E-LATEST-USER-OBSERVATIONS; E-P0-CLEANUPFINAL; E-P0-COMPACTIONDEFAULT; E-P0-CONDA-RESIDUAL; E-P0-PATH315; E-P0-PRESERVE313; E-P3; E-P4; E-PLAN; E-READONLY-NATIVE-VIOLATION; E-TRANSPORT-DECISION; E-TRUTH; E-TRUTH-INDEPENDENT; ROOT-ACCEPT-COLD-TRUTH-20261115; ROOT-ACCEPT-DELIVERY-HYGIENE-CONTEXT-20261115

## D29

Источник: контрольная точка после крупного шага

Потребители: [общая методика](method/README.md), [Sol](method/sol.md), [NEXT](NEXT.md), dev/sol/STATE.md, RESUME.md и manifest; следующий исполнитель

Условие: Sol / решение, приёмка, сведение, поставка, закрытие фронта, существенный отказ или переход сессии

Проверка: Обновить canonical once, generate/check views; manifest last; отдельный cold read восстанавливает права/версии/остаток без старого чата и protected history.

Требования: C01; H09

Текущее evidence: E-BOUNDED-MXC; E-CURRENT-RECONCILIATION-20261115; E-DELEGATION; E-FINAL-COLD-CONTINUATION; E-PLAN; E-TRUTH; E-TRUTH-INDEPENDENT; ROOT-ACCEPT-COLD-TRUTH-20261115

## D30-GITHUB

Источник: I-BOUNDARIES / direct decisions14.11

Потребители: Root source reading; future P12 release

Условие: Новая первичка или конкретная подготовка public objects

Проверка: Related primary reading allowed through available tools; no new accounts/remotes/mutations now; exact release decision later.

Требования: C37; C38

Текущее evidence: —

## D31-MINIOBS

Источник: SRC-PLAN / C15

Потребители: P2 observation surface; P3 work/attempt tree

Условие: Новая work/actor projection или UX layout

Проверка: Mini-obs возвращён вP2; real observed identities/status/opening, no fake opaque children and no D5/session monitor.

Требования: C15; C17

Текущее evidence: E-BASE-TECH; E-COMBINED-R6; E-COMPOSER-RESTORED; E-PLAN

## D32-HEADLESS

Источник: SRC-USER-HEADLESS-20261115

Потребители: Root headless controller; owned ordinary native zone; current continuation views

Условие: Native zone turn, effort change, result acceptance or optional later direct-CLI extension

Проверка: One owner, explicit session/config revision, fixed issued scope, useful independent result, requested/effective separation, no live profile reads or premature config publication.

Требования: H07; C05; C07; C12; C14; C34

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-BOUNDED-MXC; E-COMBINED-R6; E-COMPOSER-RESTORED; E-DELEGATION; E-HEADLESS-RUN; E-HYGIENE; E-LATEST-USER-OBSERVATIONS; E-PLAN; E-READONLY-NATIVE-VIOLATION

## D33-NEXT-JOINT-REQUIREMENTS

Источник: SRC-USER-NEXT-REQUIREMENTS-20261115

Потребители: repo/tasks/SOL-PROJECT-TRUTH-20261114.md; repo/NEXT.md; dev/sol/RESUME.md; later implementation briefs

Условие: Joint architecture agreement or new confirmed route result changes the next assigned action

Проверка: Compare direct user decision, actual version/proof and affected current instructions; retire contradictory active claims, preserve scoped historical evidence.

Требования: C01; C06; C14; C16

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-BOUNDED-MXC; E-COMBINED-R6; E-COMPOSER-RESTORED; E-CURRENT-RECONCILIATION-20261115; E-DELEGATION; E-FINAL-COLD-CONTINUATION; E-LATEST-USER-OBSERVATIONS; E-PLAN; E-READONLY-NATIVE-VIOLATION; E-TRUTH; E-TRUTH-INDEPENDENT; ROOT-ACCEPT-COLD-TRUTH-20261115

## D34-CODEX-NATIVE-BINARY

Источник: SRC-CODEX-PUBLIC-BINARY-20261115

Потребители: repo/execution/src/backend.rs; native readonly/kernel/model proof consumers; fresh reviewer launch route; current native-capability claims

Условие: Installed native binary/version or relevant applied profile/route changes before dependent effects

Проверка: Check actual public version/SHA, identify affected contracts, revalidate needed positive/negative paths before use; reuse unaffected proof. Current process is Root-owned/manual, not global automated enforcement.

Требования: C06; C14; C16

Текущее evidence: E-AUTH-CAUSE-FIX; E-BASE-TECH; E-COMBINED-R6; E-COMPOSER-RESTORED; E-CURRENT-RECONCILIATION-20261115; E-LATEST-USER-OBSERVATIONS; E-PLAN; E-READONLY-NATIVE-VIOLATION
