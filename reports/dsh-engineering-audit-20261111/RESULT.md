# DSH-07/r2 — инженерный аудит Fractal и физическое завершение

**Одна итоговая сдача мастер-сессии dsh.** Это подготовительное инженерное поручение: продуктовый код, live-конфигурация, установки, native-пилоты и Grok не запускались и не менялись. Приёмка и сведение — за архитектором; PR в dev создаётся после commit этой сдачи (ссылка — в PR/финальном сообщении).

---

## 0. Краткий вердикт

1. **Редакция получена и зафиксирована.** `ISSUED_SHA` = `54bb91299580af2e3e51d529170de43e1b278aba`, `BASE_SHA` = `5bbb2124d7e35c0529c92e7aa72137ecc337bd35`, `START_SHA` = `8f5f682a45b2c95e5705086c3e1392bd8e3e3ace`. Во время работы `origin/dev` сдвинулся на docs-only PR #17 до `83b4940d31b0ddd40321848b3b51fc356a7e9104`; дельта учтена, r2 не расширена.
2. **Архивный вход совпал по идентичности.** `fractal-full-context-dsh07-transfer.zip`: 322 037 242 байта, SHA256 `8edf109e244070905de9d443c738775a8b41ca0567909683d2342afbfb6d3518`; распаковано 8 287 файлов / 617 569 882 байта; `SHA256SUMS.json` — 8 286/8 286 без расхождений. Структурный проход закрыт; **содержательный проход — частичный**, точный остаток в §2 и `evidence/archive-coverage.jsonl`. Поэтому формулировка «полный архив проверен» в этой сдаче **не ставится**.
3. **Физические долги:** 13 старых remote refs удалены с защитой expected HEAD; `work/candidate-audit-20261110` сохранён как живая ветка архитектора. Windows-корни `control-dsh04/05/06` приведены к поимённому остатку; защищённый `working-20261110` (7/7 SHA) и приватный архив (`e177a0dc…`) не изменены. Подробно: `evidence/git-refs.md`, `evidence/cleanup.md`.
4. **Главный инженерный вывод:** не «готовая основа целиком», не «перепись целиком», а **гибрид: собственный тонкий Rust-хост Fractal + native-адаптеры dsh/Grok + выборочное переиспользование уже доказанных контрактов/механизмов**. Ключевой готовый актив — canonical-v2 contract событий/частей/журнала; ключевой старый код — fc-talk/fc-bus/fc-hire/fc-graph и Python fractalmem, но как исторический материал, а не как текущий runtime. Существенная альтернатива — готовое окружающее приложение (T3 Code) с Fractal-sidecar; она быстрее к окну, но хуже сохраняет собственную идентичность, Rust-слой и семантику прав/опыта.
5. **Глубина:** скалярная «ручка глубины» не нужна и не доказана (`mode=creator|standard` — не глубина; effort уже меняет investigation/verification propensity). Рекомендуется **один адаптивный work-scope contract**: критерий достаточности → минимально достаточный старт → расширение только при провале проверки/пробеле → trace и стоимость. Отдельно от effort, проверки, делегации, контекста, автономности и бюджета; UI показывает requested/delivered/observed раздельно.
6. **Кандидат первого результата:** вертикальный срез «окно → dsh → canonical-журнал → stop/resume → один проверяемый опыт»; без второго провайдера, фоновой делегации, графа и полной шины. Критерии и отрицательные случаи — §7. Ничего не реализовано и не активировано.

---

## 1. Вход, база, среда и доступные источники

### 1.1 Редакция и Git

| Поле | Значение |
|---|---|
| Задание | `tasks/DSH-07-engineering-audit.md`, редакция r2, 217 строк |
| ISSUED_SHA | `54bb91299580af2e3e51d529170de43e1b278aba` — immutable-выдача r2 (URL пользователя) |
| BASE_SHA | `5bbb2124d7e35c0529c92e7aa72137ecc337bd35` |
| START_SHA | `8f5f682a45b2c95e5705086c3e1392bd8e3e3ace` — dev с ISSUED; ветка `dsh/engineering-audit-20261111` |
| HEAD этой сдачи | commit с этим отчётом; полный SHA — в PR (обязательно) и `git log -1`; здесь самоссылочный hash не подставляется; START остаётся 8f5f682 |
| Сдвиг dev | `8eb347b664f172d5e0d1ed75d53ac8730231ef61` + merge `83b4940d31b0ddd40321848b3b51fc356a7e9104`; только `NEXT.md`, 0 кода/архитектуры |
| main | `56a03363e9bf724db72818f8d8a4baa92394b98b` (принятый документный этап, не готовность продукта) |

Проверено: `5bbb212` — предок `54bb912`; `54bb912` — предок `8f5f682`; `8f5f682` — предок `83b4940`. Задание в рабочей копии побайтово совпало с ISSUED (с точностью до BOM/переводов строк; SHA256 локальной копии `2A8B7EC6…`).

### 1.2 Архив

См. `evidence/archive-identity.md`. Кратко: размер и SHA256 совпали; 8 287 физических файлов, 8 285 уникальных хешей (2 пары точных дублей); `FILE-INDEX` 8 269 + 18 корневых; `ALIASES` 42 554 логических пути; `EXCLUSIONS` 15 228 (13 482 toolchain/opaque, 1 456 dependency/credential, 199 path policy, 91 secret-signature); `READ-ERRORS` 1; вложенный `BASE-373/fractal-handoff-20261107.zip` — SHA256 `ff871cf3…`, 305 записей.

### 1.3 Среда и границы

- Windows ПК; Git 2.54; Python 3.13/3.15; `gh` авторизован как `aimpale` (repo scope). GitHub — только чтение/refs и PR; продуктовые правки не делались.
- Установленный dsh: `DeepSeek Harness 0.2.2-rc.1`; live-профиль `C:\dsdev\profiles\desktop` (не изменялся). `agent-default-model`: `deepseek-official / deepseek-flash / max`; `permission`: `workspace-write` по умолчанию, `danger-full-access` через `DSH_DEFAULT_PRESET`; `goal` defaultMaxGoalRounds 256; `subagent` maxDepth 1 / maxActiveSubagents 8; `plan-mode` и `compaction-basic` в этом профиле inactive. Это **конфигурация чтения**, не предложенная Fractal-настройка.
- Источники: (а) полный корпус; (б) `design/` канонический свод — 1 768 записей, 157 source-passports; (в) старый код `fractalcode@a309c7c…` и `fractalmem@204dd47…`; (г) прежние доменные аудиты `reports/system-understanding-20261110/domains/*` (pinned `cef620a0`); (д) самостоятельная внешняя первичка (пины/лицензии — §5 и `evidence/external-sources.md`).
- Не запускались: архивный продукт, `fc.exe`, `fcview`, тесты/сборки старого кода, native CLI-пилоты, Grok, live-провайдеры, установки, watcher/таймеры, RDC. `C:\dsdev`, live dsh, сессии/креды не трогались.

---

## 2. Обязательный полный архивный проход: учёт, охват и вердикт

### 2.1 Состав

| Раздел | Файлов | Байт | Что это |
|---|---:|---:|---|
| `CURRENT` | 1 572 | 88 511 053 | «текущий» recovery-срез: fractalcode `a309c7c`, fractalmem `204dd47`, методы/аудиты/ревью/патенты |
| `PC-ACCESSIBLE-CONTEXT.zip.contents` | 2 098 | 71 669 849 | доступный проектный корень ПК: fractalcode/dev, fractalmem, fractal-map, run-outputs |
| `BASE-373` | 320 | 29 210 776 | handoff 07.11: DESIGN/SENSE/DISTILL/373 ID/волна/реестр |
| `WORKSPACE-HISTORICAL` | 3 727 | 247 955 247 | пять поколений продукта, прототипы, отчёты, исходники, медиа |
| `PERSISTENT-HISTORICAL` | 552 | 150 017 671 | durable-снапшоты, wipe-protect, grok-bot assets |
| корневые metadata | 18 | ~28,7 МБ | ALIASES/FILE-INDEX/SHA256SUMS/EXCLUSIONS/TOPIC-*/README |

Текст 6 964 файлов / 281,9 МБ; бинарь 1 323 / 335,7 МБ. Точные размеры/типы — в `archive-identity.md`.

### 2.2 Как читали

- Мастер: канонический свод и его passport-и; ключевые design-записи; старый код и контракты; установленная конфигурация dsh; сведение fork-отчётов.
- 16 уникальных полезных fork (предел задания): 12 исследовательских читателей — f01 код CURRENT, f02 CURRENT-документы, f03 PC-контекст, f04 BASE-373, f05 WORKSPACE-документы, f06 WORKSPACE-код, f07 PERSISTENT/чаты, f09 hosts/frameworks, f10 depth, f11 memory, f13 media, f15 memory-chain; плюс f08 refs, f12 проверка уборки/refs, f16 независимый ревью сдачи, f17 видео. f14 — продолжение f04, не отдельный fork. Часть fork дала отчёт с точным охватом и непокрытым; мастер сверял швы и не суммировал голоса.
- Для каждого объекта: путь + SHA256 + размер + тип + назначение; для групп — статус `full` / `partial` / `machine` / `unread` / `excluded` и фактический читатель. Машинный разбор логов/JSON — не «смысловое чтение»; это помечено отдельно.

### 2.3 Охват по крупным зонам (зоны пересекаются, цифры не складывать)

| Зона / fork | Объектов | Прочитано содержательно | Машинно | Осталось непокрытым |
|---|---:|---|---|---|
| `CURRENT/fractal-recovery/src` (f01) | 745 / 15,5 МБ | ключевые цепи: fc-cli, fc-talk, bindings dsh, fc-view state/talk, fc-hook, fc-reflex, fc-hire, fc-exec, fc-route, fc-bus, fc-graph, FM store/hook/select/mcp | инвентарь, `mod`↔файлы, surface↔enum, тесты, grep callers | тела fc-graph/index/lang, fc-hire/place/dsh/host, fc-providers/client, fc-journal/gate/land/janitor/verify, ~2 800 строк view/state, fm-learn/rules/select тела, глубокая семантика Python capture/lifecycle/teacher |
| `CURRENT` без src + `method-v2-work` (f02) | 827 / 73,0 МБ | ~40 документов / 0,8 МБ: нормы, все accept-вердикты, FM-HIST, патенты, UI-inventory, MAP | 749+233+150 файлов, aliases | тела `audit/*.fix*` (~3,5 МБ), `review/*dsh-logic*` (~4 МБ), `logs/*.err` (~5 МБ), `origins`, eng-pack, method-v2 bundles |
| `PC-ACCESSIBLE-CONTEXT` (f03) | 2 098 / 71,7 МБ | 26 файлов / ~175 КБ: FM PROJECT/README/Cargo, store/select/hook/teacher/capture, FC dev docs, FCM PLAN/PER-TARGET | 4 JSONL (2 998 записей), ALIASES/FILE-INDEX/EXCLUSIONS, 2 098 inventory, FMS↔CURRENT byte compare | 18,7 МБ `fractal-map/logs` (409 транскриптов), 17,8 МБ `fractal-map/review` (201 файл), `fractalcode/dev/архив` 1 085 файлов, FMS tests/checks |
| `BASE-373` (f04 + f14) | 319 / 22,7 МБ | 26 файлов / 1,1 МБ: DESIGN, SENSE-ENGINEERING/COMPARE, DISTILL/REVIEW, wave FIX/P01–P03, claims r0/r1 | 77 файлов wave-results, 169 строк crosswalk, SHA | ~215 файлов / ~11 МБ: `plan-input` (65 / 4 МБ), `remaining-v2-reviewer` (67 / 2 МБ), MASTER-SUMMARY/дельты, JOURNAL/PLAN, сессионные логи P04–P10 |
| `WORKSPACE-HISTORICAL` (f05 docs + f06 code) | 3 727 / 248 МБ | ~55 документов / 2,2 МБ + ~40 файлов кода / 0,9 МБ: окно Р1–Р26, 128/129, gb/w3, инспекция, hire/memory | списки версий, alias-сверки, manifests, grep | `backup-20261106` chat events (132 МБ), медиа (~136 МБ), тела 319 `.py` + 208 `.rs`, 700 КБ checks, 330 КБ договоров, реестр 750 КБ, 19 логов box, 542 `.rgba` |
| `PERSISTENT-HISTORICAL` + `backup-20261106` (f07) + медиа (f13/f17) | 961 / 288,5 МБ | 35 текстов / 1,1 МБ: ROLES/PLAN/JOURNAL/HANDOVER, DESIGN-SYSTEM-MEANING, canonical-v2 contract, window PLAN/UI-SYNC, step2 index, 4 chat-attachment md; 34 изображения + 12 docx + 8 ttf; 9/9 mp4 декодированы (f17): 2 записи Linux-прототипа, 1 approved mascot loop, остальное AI-клипы | 549 медиа (классификация), 1 286 объектов (SHA/dHash/классы), 375+108 деревьев, TOPIC/EXCLUSIONS | 664 изображения не открыты; 541 `.rgba` — кадры анимации; 1 `.res` — Win32-иконки (f17), не Slint; 3 `.exe.bak`; 73 chat-attachment не найдены; `.git`/шрифты исключены; 2 входа плана отсутствуют; стенограмм нет |
| root metadata | 18 | 18/18 | — | — |

### 2.4 Что дал проход по существу

1. **Стенограмм чата и message id в корпусе нет.** `PERSISTENT-HISTORICAL`/`backup-20261106` — артефакты, созданные в ходе чатов (журналы, планы, контракты, отчёты, макеты); «слова Юрия» — дайджесты lead/design/reviewer или `[Ю]`-парафраз. Дословная речь 11.11 есть только в `design/items` (current-conversation) вне архива. Поэтому нельзя выдавать архивный дайджест за стенограмму.
2. **Старый код — не «набор прототипов», а связный продукт в пяти поколениях.** Три поколения — реальный Rust: `fc` 20 крейтов, 29 верхних команд, **2 073 `#[test]` в CURRENT/src** (f01; 1 604 — в старом gb-поколении, f06), шина SQLite, права `decide`, QuickJS-codebox, hire с worktree/диффом/распиской, граф tree-sitter, окно Slint. Это доказывает достижимость многих механизмов; не доказывает нынешний runtime.
3. **fractalmem — живой Python+SQLite, а не Rust-крейты.** Python-слой (36 модулей, `fractal.db` schema v2) реально вызывается хуком/MCP; Rust `crates/fm-*` — отдельная незавершённая перепись. `fm-wire/src/lib.rs:14` объявляет `mod hook`, а `hook.rs` исключён как possible secret; дерево в сохранённом виде не собирается. «Один писатель» — декларация: Rust `fm-store` открывает тот же файл на запись.
4. **Ни одна зона старого аудита не принята.** Все зональные вердикты — ВОЗВРАТ; «ПРИНЯТО» есть только у дельт 3 ID и плана RUD; MAP-rev/rev2 — оба возврат. 6 зон (Z01/Z04/Z07/Z08/Z12/Z14) не имеют fix/вердикта. 373/DISTILL — «годен с поправками», не принят; 3 блокера статусов; волна завершена 4/11, P04–P10 умерли на 402; реестр r1 без вердикта.
5. **Есть готовый canonical-v2 contract** (319 строк): 11 событий, 6 видов частей, 7 форм показа, provider/model pair, turn.start с фактическими mode/effort/session, ровно один turn.end, tool call_id, archive-not-delete, секрет-санитайзер, один writer на thread, recovery хвоста. Это спецификация, не работающий producer; но она снимает большой класс проектных вопросов.
6. **Глубина как сессионная ручка не реализована.** Исторический `mode=creator|standard` — preset, не глубина; в `Binding::Plan` его нет, он только в start/meta/index. В композере исторически provider/model/«сколько думает»/право, глубины нет. 11.11-требование — новое.
7. **Фон и окно разделены не полностью.** `fc-talk` — дочерний процесс окна; `Drop` окна убивает дерево (`view/talk.rs:547`). Фоновые hire/reflex имеют другого владельца, но общая логическая задача/история между ними не доказана.
8. **Приёмка ≠ работа.** Примеры: 79/0 по 79 пунктам при 73/225 сломанных обещаний; 146/0 и install 63 ok при `fc verify` код 1; кэш гейта выключен, lookup только по размеру, hardlink портит объект; writer.lock реализован, но 80–95% кода волн шло через Shell Curator, `fc land` не звали.
9. **Граф и кэш — разные объекты.** `fc-graph` — реальный code graph (scan→tree-sitter→SQL→docs→stamp); knowledge/provenance graph в старом коде отдельный и не общий. `GateCache` — build/lint/fmt, не verdict; `test` всегда свежий. Смешение этих слоёв — частая ошибка прежних сводок.
10. **Runtime-свидетельств в корпусе почти нет.** Все «проверено» — статика/offline/fixture/логи; единственная узкая runtime-приёмка `WA-vitality` (fc-land 83 passed) — на worktree-копиях, без SHA; установленный `fc.exe` имеет другой embedded SHA, чем аудируемый `a309c7c`. Аудируемый код ≠ установленный бинарь.
11. **Медиа подтверждают дизайн, но не работоспособность.** 43 сцены окна (42 step2 + step0), лента, 5 «возможных макетов» — это Moon Silver арт-референсы/копия step0, а не скрытое UI-решение; 542 `.rgba` — кадры анимации маскота (144×144×4, timeline 14 состояний/15 fps), не решения; 38 артбордов Grok — AI-мокапы, ни один документ на них не ссылается. f17 декодировал 9/9 mp4: два — записи **работающего Linux-прототипа** (`living-grain-sea.mp4` при 84% контекста, `7d2ad772…` при 38%, 1600×1000, Xvfb/софт-рендер), один — утверждённая петля маскота (`6d69ce0a…`, approval-строка в спеке), остальное AI-клипы; `app.res` — Win32-иконки, не Slint. Данные в сценах фикстурные (`commit d47c384c…` — последовательный hex, «снимок — фикстура», «синтетика»); runtime-тест: `Windows_runtime_test: Not performed: Wine is not installed`, Linux/Xvfb `READY 1600x1000` + 4 PASS; Windows PE собран кросс-компиляцией, но не исполнялся; два exe с разными SHA, ни одного в корпусе. Три fault-сцены (`3-diff-ring`, `14-fault`, `32-obs-faults`) отсутствуют — как раз те, что доказывали бы «сломано».

### 2.5 Вердикт охвата

- **Идентичность и структурный состав — закрыты:** все 8 287 объектов хешированы, манифесты сверены, aliases учтены, вложенный ZIP проверен.
- **Содержательный проход — частичный.** Полностью/адресно прочитаны решающие документы и цепи, машинно разобраны логи/JSON/медиа-классы, но остаются перечисленные в §2.3 непрочитанные тела (в основном исторические аудиты, review-логи, тела крейтов, медиа). По правилу §2, п. 6 задания это означает: **полный архивный проход не закрыт; сдача в этой части частичная.** Для закрытия нужен адресный добор: `plan-input`/`remaining-v2-reviewer` (f14 уже начат), тела `fc-journal/gate/land/janitor/verify`, `fractal-map/logs|review`, `fractalcode/dev/архив`, 700 КБ checks, медиа-выборка. Оценка влияния: на архитектурный вердикт эти остатки влияют ограниченно (их выводы уже пересказаны в прочитанных A/доменных аудитах), но формально охват неполон.

---

## 3. Связная модель Fractal

### 3.1 Пользовательская цепь

```
композер (provider/payer · model · effort · work scope · права)
   → primary session (одна вкладка = одна основная сессия)
   → native executor (dsh/Grok/Claude CLI; свой loop/инструкции/скиллы/MCP)
   → события/части/результат (canonical journal)
   → ответ, история, опыт, наблюдение
   → следующий ход · смена исполнителя · другая primary-вкладка · stop/restore
```

Фон — необязательная делегация основной сессии (hire/subagent) либо разрешённые реакции/пробуждения; окно не владеет всеми фоновыми жизненными циклами. Общие: история/опыт/контекст/данные/права/координация/наблюдение. Это **функциональная модель**, а не десять обязательных сервисов; лёгкий вопрос не требует job/найма/ритуала.

### 3.2 Что доказано, что является замыслом, что неизвестно

| Утверждение | Статус | Точная опора |
|---|---|---|
| Окно → `fc talk --json` → native CLI → NDJSON-события → журнал/meta/index + bus-запись | **код с caller** (исторический) | `fc-view/src/state.rs:767`, `fc-talk/src/talk.rs:385`, `fc-cli/src/main.rs:373`, `event.rs`, `store.rs`, `record.rs` |
| Per-turn provider/model/effort; dsh получает patch `agent-default-model` | **код с caller** | `fc-talk/src/request.rs:265`, `bindings/dsh.rs:104–122`; `--profile headless`, `--patch`, `--session-id` |
| `mode=creator|standard` доставляется в native | **опровергнуто** | `bindings/mod.rs:40–67`: в `Binding::Plan` нет mode; только start/meta/index |
| Глубина/`work scope` как отдельная ручка | **не реализовано** | `SESSION-WORK:*` — предложение 11.11; в истории depth = свойство аудита/передачи, не сессии |
| Продолжение логической задачи через native session | **частично, код** | `--session-id`/`--resume`; `store.rs:139–175` перезаписывает provider/model/cwd, session — только если Some; статический контрпример |
| Фон переживает закрытие окна | **частично** | talk-child убивается `view/talk.rs:547`; hire/reflex — отдельный владелец; общая задача не доказана |
| Шина/письма/claim/stop/reflex | **код с caller** (исторический) | `fc-bus/src/ops/{letter,claim,record}.rs`, `fc-reflex/src/daemon.rs`, `letter::tick` |
| Права `word×action×target×place`, 6 never | **код с caller** | `fc-route/src/rights.rs:35–115`; `fc-exec/src/rights.rs:46–74` |
| Богатая Capability (budget/expiry/revoke) | **код без production caller** | `fc-route/src/capability.rs`; только tests/talk record/channel |
| Hire: worktree/территория/дифф/расписка/сторож | **код с caller** (исторический) | `fc-hire/src/hire.rs:127–308`, `place.rs`, `watch.rs` |
| `place::carry` восстанавливает частичный diff | **API без caller** | `place::carry:234–248`; `hire::run` не зовёт |
| Code graph → SQL → query/MCP | **код с caller** | `fc-graph/src/index.rs`, `tools.rs`, `mcp.rs` |
| Python fractalmem capture→select→hook/MCP→outcome | **код с caller** (исторический) | `fractalmem/{hook,capture,select,store,teacher,mcp}.py`; `episode.py` |
| Rust fractalmem собирается/является текущим | **опровергнуто** | `fm-wire/src/lib.rs:14` mod hook без hook.rs; `fm-cli/main.rs:18` mod docs без docs.rs; excluded files |
| Canonical-v2 event log работает в production | **спецификация/фикстуры** | `canonical-v2-contract.md:73–157`; producer-v2 отсутствует; W step1 goldens/oracle |
| 373 ID покрыты смыслом | **опровергнуто** | REVIEW: 373/373 = наличие записей; 111/373 evidence; 171 note обрезаны; 3 блокера |
| Зоны аудита приняты | **опровергнуто** | все зональные вердикты — ВОЗВРАТ; «ПРИНЯТО» только дельты/план |
| Текущий runtime продукта | **неизвестно/отсутствует** | новых product-крейтов нет; установленный `fc.exe` ≠ аудируемый commit |

**Хотя бы одна реальная цепь до потребителя/проверки (не только API):** native tool event → `fc-hook` нормализует и пишет `bus.observe` (session/message) → `fc-journal/doors.rs:38` читает статус для `fc state` (2 с), а `fc-reflex` `letter::tick` (`daemon.rs:120`) поднимает due-письмо и будит dsh `--profile --json --session-id` (`letter.rs:306–445`). Это доказывает, что шина/хук/рефлекс — не декларация; границы: wake только dsh, синхронный tick блокируется, полной симметрии Grok/Claude нет.

### 3.3 Пять повреждённых переходов (переносимый чек-лист)

Из SENSE-ENGINEERING (`A:599`), подтверждено доменными аудитами:

1. **доставка → вердикт:** «подано» (delivered) не равно «прочитано/применено»; optimistic marker в `fc-talk/memory.rs`.
2. **accept → применимость:** `fc accept`/lifecycle может вернуть good, но запись/теги/карантин не совпадают; `accept --when` теряет теги.
3. **quarantine → report:** отчёт/счётчик не отражает карантин; operation-ok ≠ конечный state.
4. **наём → память:** hire→layer с пустыми tools/facts; опыт найма не доходит до обучения.
5. **owner → форма:** решение владельца не становится проверяемой формой/полномочием автоматически.

Эти пять переходов — обязательные контракты для первой реализации; они важнее числа крейтов/таблиц.

---

## 4. Решающие архитектурные предпосылки: срез зависимостей

Легенда: **[Т]** прямое требование/решение пользователя; **[К]** прочитанный код с production caller; **[Д]** контракт/фикстура/спецификация; **[О]** старый отчёт/лог/наблюдение; **[Г]** гипотеза/предложение; **[Н]** неизвестно/не доказано. «Pin» — `a309c7c…` (FC), `204dd47…` (FM), repo dev `8f5f682`/`83b4940`, external pin — в §5.

### 4.1 Продукт, окно, сессия

| # | Утверждение/решение | Статус и точный source/pin | Предпосылка | Механизм/state/reader/consumer | Владелец/граница | Что изменится при опровержении | Неизвестное/достаточная проверка |
|---|---|---|---|---|---|---|---|
| 1 | Пользователь работает в своём окне Fractal с выбранным основным исполнителем; композер отдельно задаёт payer/provider, model, effort, depth | **[Т]** `design/items/product.jsonl:PRODUCT.WINDOW-SESSION`; `PRODUCT.SESSION-DEPTH`; current-conversation 11.11 | Окно — не тонкий лог, а полноценный клиент; native CLI за интерфейсом | UI state (`fc-view/state.rs:721–814`) → `talk` request → native; consumer — пользователь/сессия | Пользователь/архитектор; окно не владеет всей логикой | Продукт может быть CLI/плагином, но теряет пользовательскую модель | Нет текущего окна Fractal; W step2 — прототип; проверить на живом сценарии |
| 2 | Основной исполнитель — native dsh/Grok; его loop/инструкции/скиллы/MCP/права сохраняются | **[Т]** `PRODUCT.WINDOW-SESSION`; **[К]** `fc-talk/bindings/{dsh,grok}.rs`; W fixtures | Native CLI доступен и стабилен; adapter не подменяет loop | spawn/stdio/NDJSON → mapper → canonical events; consumer — журнал/UI | Адаптер — граница Fractal; native — владелец loop | Придётся строить свой loop (framework/ACP-host), растёт цена | Нет live-проверки dsh/Grok в этом поручении; версии/профили — future |
| 3 | Per-turn выбор provider/model/effort доставляется в native; `requested` ≠ `effective` | **[К]** `fc-talk/src/request.rs:265–382`; `bindings/dsh.rs:104–122`; Claude `--effort`, Grok `--reasoning-effort` | Модель/effort входят в native patch/флаги; patch принимается | request.resolve → Binding::Plan → patch/env → start/end; consumer — модель/UI | Fractal владеет выбором; native — исполнением | Если patch не применяется, UI показывает ложный выбор; нужен effective-канал | `mode` не доставлен; effective/observed нет; проверить на установленной версии |
| 4 | Одна логическая задача продолжается при смене native session/вкладки/исполнителя | **[Т]** `PRODUCT.SC2`, `U13`; **[К]** `--session-id`, hire resume; **[О]** store bug | Есть task/session state вне native session; handoff достаточен | task/session record + native_session + summary; consumer — следующий turn | Сессия/контроллер; native history — не proof | Без state смена = новый чат; опыт/права теряются | Нет полного cross-shell E2E; проверить stop/resume + switch |
| 5 | Глубина работы — отдельная семантика с полезным эффектом при одном исполнителе; не effort/проверка/рекурсия/контекст/бюджет | **[Т]** `PRODUCT.SESSION-DEPTH`; **[Г]** `SESSION-WORK:semantics`; **[О]** истории depth в композере нет | Можно определить наблюдаемый охват/достаточность; native это не ломает | work_profile + критерии + бюджет; consumer — инструкции/контроллер/проверка | Пользователь выбирает intent; контроллер enforcing; native effort отдельно | Если эффекта нет — ручка вредна; оставить task contract/adaptive | Нет реализации; нужен A/B сценарий (см. §6) |
| 6 | Основной исполнитель может делегировать в фон; окно не убивает разрешённую работу | **[Т]** `PRODUCT.WINDOW-SESSION`; **[К]** `fc-hire`, `fc-reflex`; **[О]** talk-child гибнет с окном | Фоновый владелец отдельный; task state общий | hire record/worker/watch → result/merge; consumer — родительская сессия | Координатор/хайр; окно — наблюдатель | Без фона продукт = синхронный чат | Общая задача окно↔фон не доказана; проверить close-window + continue |
| 7 | Другая пользовательская вкладка — другая основная сессия, не фоновой делегат | **[Т]** `PRODUCT.WINDOW-SESSION`; **[О]** W step2 tabs | Несколько primary sessions конкурируют за ресурсы/права | tab → session controller → native; consumer — пользователь | Пользователь/контроллер | Один глобальный turn-limit/lock сузит продукт | Конкурентность/лимиты не проверены; нужен сценарий двух вкладок |

### 4.2 Опыт, данные, права, координация

| # | Утверждение/решение | Статус и точный source/pin | Предпосылка | Механизм/state/reader/consumer | Владелец/граница | Что изменится при опровержении | Неизвестное/достаточная проверка |
|---|---|---|---|---|---|---|---|
| 8 | Опыт должен менять понимание/действие/результат, а не быть складом | **[Т]** `EXP-GOAL`; **[К]** Python `capture→select→hook/MCP→green/red`; **[О]** 0 правил из 5 948 ошибок | Есть наблюдаемый outcome и достаточная доставка | atom/offer/episode/outcome; consumer — следующая подача | Пользователь — цель; слой — гипотеза/статус | Если причинности нет, это архив/шум; не обещать обучение | Нет принятого causal E2E; нужен контроль с/без опыта |
| 9 | Provenance/currentness/status различаются; candidate ≠ law; отзыв действенен | **[Т]** `U15/U19`, `EXP-STAGES`; **[К]** `fm-store/schema.rs`, `lifecycle.py`; **[О]** F-06 | Статус/источник/evidence хранимы; consumer их читает | atom.status/source/evidence + selection; consumer — подача/UI | Владелец записи; не UI | Свод будет подавать гипотезу как закон | Нет полной immutable history; `evidence.was` — ограниченный след |
| 10 | Права/отзыв: word×action×target×place, 6 never, ребёнок не шире родителя | **[К]** `fc-route/src/rights.rs:35–115`; `fc-bus/channel.rs`; **[О]** capability без caller | Native и codebox читают одну policy; отзыв доходит | decide → ask/deny; consumer — exec/native flags | Пользователь — never/расширение; система — enforcement | Окно/агент могут превысить права | Нет полного runtime enforcement budget/expiry; проверить deny/revoke |
| 11 | Удаление содержания, прекращение использования и служебный след — разные операции; копии/производные учитываются | **[Т]** `U18–U20`; **[К]** `forget` удаляет atom+FTS; **[О]** удалённое возвращается из summaries/logs | Есть карта копий/производных; consumer уважает revoke | delete/retire/quarantine + FTS/docs/offers; consumer — поиск/подача | Пользователь — область/право; система — исполнение | «Удалили» станет ложью; приватность нарушится | Нет полного propagation; нужен negative test delete→recall |
| 12 | Шина/события/рефлексы/наблюдение — общие возможности с потребителями, не конвейер каждого сообщения | **[Т]** `SYSTEM:interaction`; **[К]** `fc-bus`, `fc-hook`, `fc-reflex`; **[О]** wake blocking/dsh-only | Событие→запись→consumer→реакция; observation отдельно | bus.db/letters/claims/sessions + daemon/wake; consumer — UI/фон | Координатор; окно не владеет всеми lifecycle | Без шины нет фона/координации; но полный старый bus не обязателен | Нет полной симметрии dsh/Grok; latency/stop не измерены |
| 13 | Code graph, knowledge/provenance и визуальный граф — разные функции | **[К]** `fc-graph` scan/parse/SQL/query/MCP; **[Т]** `U19`; **[О]** старый graph мёртв после land | Разные источники/читатели; не один atlas | code files/symbols/edges; consumer — навигация; knowledge — atoms/edges | Инженерный владелец; не UI | Смешение даст ложную «единую память» | Нет текущего knowledge graph; code graph — исторический |
| 14 | Кэш/классификатор/SQLite-поле выбираются по потребителю, а не по слову | **[Т]** `BRIEF:C1/C2/C3`; **[К]** GateCache hit/served; **[О]** cache lies (size-only/hardlink); classifier Z1k | Есть ключ/валидность/consumer; иначе пересчёт | gate cache / test binary / SQL aggregate / classifier; consumer — конкретный | Владелец consumer | Преждевременный cache/classifier добавит ложную актуальность | Нет измеренной пользы; конкретная схема не выбрана |
| 15 | Build/verdict/acceptance — разные объекты; зелёный лог не приёмка | **[К]** `fc-gate`, `fc-land`, `fc-verify`; **[О]** 79/0 при 73/225, verify=1 | Есть свежий прогон/evidence и читатель | log → verdict → merge; consumer — интегратор | Интегратор; не автор | Ложный green/чужой verdict | Нет текущего runtime; проверить red/stale/чужой log |
| 16 | Продуктовый Python-слой переносится в Rust; Node не переоткрывает перенос | **[Т]** `EXP-RUST-PORT`; **[К]** FC 20 крейтов; **[О]** FM Rust не собирается | Перенос по слоям, не big-bang; Python FM — reference | Rust crates/exe + SQLite; consumer — продукт | Пользователь — направление; архитектор — объём | Смена направления потребует решения пользователя | Точный scope/срок не задан; FM Rust — частичный |
| 17 | Настройка/политика должна иметь reader/enforcement/наблюдаемый результат; документ/поле/ACK не равны исполнению | **[Т]** `METHOD-CONFIG-CONTRACT`; **[К]** dsh config read; **[О]** skill not delivered 3/5 | Есть native/software/instruction канал и проверка | config → reader → native prompt/policy → observed | Владелец политики; native — исполнение | UI покажет настройку без эффекта | Нет Fractal policy runtime; проверить requested/delivered/effective |
| 18 | Поздний результат старого executor/attempt не перезаписывает текущий; rewind не отменяет shell effects; сбой ≠ лимит ≠ неизвестный исход | **[Т]** `CTL-UNKNOWN-EFFECT`, `CTL-STOP-STATES`; **[К]** `fc-bus` stop/close, `fc-hire/watch`; **[О]** `stop_subtree` без kill, `place::carry` без caller | Есть task/attempt identity, текущие права, видимый unknown | late-result keyed by task/attempt → merge only with current rights; consumer — merge/UI | Контроллер/интегратор; native — эффект | Дублирование/перезапись побочных эффектов; ложный rollback | Нет late-result E2E; нужен сценарий «старый result пришёл после stop/смены» |

**Почему срез достаточен для вердикта.** Он покрывает все обязательные свойства пользовательской цепи (окно/сессия, native, продолжение, фон, опыт, права, данные, координация, наблюдение) и все пять повреждённых переходов; исключены только исторические детали, не меняющие выбор состава: имена старых крейтов/таблиц, полные тела аудитов Z01–Z14, медиа-ассеты, старые числа/метрики. Влияние исключённого ограничено: оно может уточнить цену/риски, но не отменяет ни одного обязательного свойства. Полный список остатка — §2.3.

---

## 5. Выбор основы: готовое, гибрид, своё

### 5.1 Что уже проверено внешне (кратко)

Полные пины/лицензии — `evidence/external-sources.md`; ниже — только то, что влияет на выбор. Статус: **[внеш]** — прочитан код/docs по точному пину; **[обзор]** — docs/README без запуска; **[непроверено]** — не удалось подтвердить.

| Семейство | Точный пин/лицензия | Что реально даёт | Чего не даёт |
|---|---|---|---|
| T3 Code (pingdotgg) | HEAD `17a6a01d`, stable v0.1.8; MIT | единственный проверенный готовый целый состав: Electron/web/mobile-окно; держит **dsh** как local ACP (`dsh --profile acp`) и **Grok** как ACP-провайдера, не подменяя loop; `session/load|resume|cancel`, импорт native-сессий, 4 режима прав, checkpoints, SQLite threads/runs/projections, background-service, Windows NSIS/winget/scoop | окно/UX — T3 (`T3 Code (Beta)`); experience/currentness нет; event log ~1 сутки, истина — projections; телеметрия по умолчанию → ingest.t3.codes/PostHog, relay → Axiom; 31 914 файлов (24 124 vendored), 5,7k issues; beta-темп |
| OpenHands software-agent-sdk | `848d6d33`, v1.61.0; MIT | Agent/Conversation loop, Agent Server REST/WS + TS client, `persistence_dir`+`conversation_id`, ACPAgent с load/resume/model switch | окна нет (Agent Canvas — отдельный repo); `request_permission` авто-одобряет все ACP-права → Fractal-права не enforced; experience снаружи; Python-сервис |
| Pi (earendil-works) | `bda408b3`, v1.5.2; MIT | расширяемый coding agent, extensions/skills | не host: ACP в дереве нет, прав нет; p2 — prototype, p3 — docs; T3 уже хостит Pi через provider-pi/RPC |
| MAF / Pydantic AI Harness / ADK / Deep Agents | MAF `python-1.25.0`; Pydantic Harness `4399efac` (archived → `pydantic-ai`); ADK `v2.14.0`; Deep Agents `0.2.7`; MIT/Apache-2.0 | полный framework: model/tool loop, state, delegation | владеет loop и API; сохранение native dsh/Grok требует адресной интеграции и дублирует bus/memory |
| acpx | `0701de4e9e31d39ee652453f240eba81b94f483b`; MIT | ACP session owner/lifecycle, shared sessions, stop/cancel semantics | Node/runtime/store; не даёт Fractal-права/опыт/приёмку; Windows parity не проверен |
| Graphiti | 0.31.2, `e911422602068a0dc28e72a1961698269e9aefb2`; Apache-2.0 | битемпоральные EntityEdge, add_episode/reference_time, invalid_at, remove_episode с опорой на другие эпизоды | нет code graph/bus/прав; group_id — партиция, не полномочие; reference server без auth; LLM на извлечение/дедуп; telemetry |
| Mem0 | 2.2.1; Apache-2.0 | extraction→ADD/UPDATE/DELETE/NONE, scope, expiration | scope — фильтр, не право; удаление без зависимостей; история `is_deleted=1`; telemetry/внешняя модель |
| LangMem | 0.0.30; MIT | read/manage раздельно, namespace, prompt optimizer | зашит в LangGraph/LangSmith; нет версий/актуальности/провенанса |
| Auto Ontology | NVIDIA; Apache-2.0 | readiness/answerability/certify, SQL-ответ с шагами | text-to-SQL над БД, 4 сервиса + NIM; не память о работе |
| Voyager | MIT | skill library: исполняемая процедура + описание | retrieval ≠ execute; нет условий/прав/удаления; Minecraft |
| RedisVL / LangCache | 0.31.0; MIT (RedisVL) | semantic/exact cache, distance threshold, TTL, per-entry TTL | semantic cache обходит статус/провенанс; `refresh_ttl_on_hit=True` продлевает устаревшее; managed — отдельная цена |
| Moka | `a616ec19e8d4ed938caf8b2c88090331d778d5da`; MIT/Apache-2.0 | in-process cache `get_with` (single-flight), TTL/TTI | без персистентности; не знает прав/статуса |
| E3 / BATS / SPLIT | E3 arXiv `2607.13034` (лицензии в repo нет); BATS arXiv `2511.17006` (лицензия не указана); SPLIT arXiv `2610.23255` (код не выпущен) | adaptive minimum-sufficient execution, budget-aware plan/verify, allocation under imperfect verifiers | research/prototype; не готовый Fractal-контроль; перенос эффекта не измерен |
| GEPA / DSPy / ACE / HarnessFlow | GEPA arXiv `2605.19633` / `gepa-ai/gepa` MIT; DSPy MIT; ACE arXiv `2510.04618` / `2a4a23d` MIT | policy/prompt search с evaluator/held-out; ACE playbook | цена evaluator/прогонов; не доказывает пользу на Fractal; HarnessFlow — не harness-search, снят |

Полная судьба всех 27 ключей `RECON:*` (использовано / обновлено / не выбрано / исключено) — `evidence/recon-dispositions.md`; пропуски семейств (Zep managed, Cognee, Letta, LangCache, SPLIT, E3 license, BATS) названы там же. Все строки таблицы — first-party repo/docs по точному пину; **runtime не проверялся**, поэтому это `[внеш]`/`[обзор]`, а не «работает». Где лицензия/код не подтверждены — отмечено в ячейке.

**Что это меняет.** Готовые memory-фреймворки не закрывают ни один обязательный пункт Fractal (code graph, bus, права, истинность). Их «граф» — факты о мире, их scope — фильтр, их удаление — не U20. Поэтому основная память — **SQLite + FM v2 schema**, а Graphiti берётся как семантика (битемпоральность, опора на эпизоды, invalidate-not-delete), не как зависимость. Кэш имеет consumer только в собственных LLM-шагах Fractal (извлечение/классификация/эмбеддинг), не в native chat; semantic cache для «ответов по памяти» запрещён, потому что обходит проверку статуса/провенанса.

### 5.2 Три способа по границам

| Способ | Что берём | Плюсы | Минусы/цена | Сохранение обязательных свойств |
|---|---|---|---|---|
| **A. Готовая основа — T3 Code** | форк/брендинг T3 (Electron/web), его ACP-слой, session load/resume/cancel, SQLite projections; Fractal-sidecar для опыта/прав/scope | **единственный проверенный готовый состав**, который уже держит dsh (`dsh --profile acp`) и Grok как ACP, не подменяя их loop; быстрый путь к окну/мультипровайдеру; Windows/NSIS | окно/UX — T3, не Fractal; event log ~1 сутки, истина — projections; телеметрия PostHog/Axiom; 31 914 файлов и beta-темп; опыт/права/currentness всё равно своими руками; Rust-слой не сохраняется | частичное: окно/ACP есть; опыт/права/currentness — sidecar; собственная идентичность/Rust — нет |
| **A2. Готовая основа — OpenHands SDK** | Python host `Agent/Conversation`, Agent Server, `ACPAgent`; своё окно сверху | зрелый runtime/ACP-клиент; persistence_dir+conversation_id; MIT | окна нет; `request_permission` авто-одобряет все ACP-права → Fractal-права не enforced; Python-сервис; experience снаружи | частичное/хуже A: права не enforced |
| **B. Гибрид — свой тонкий Rust-хост** | canonical-v2 contract, fc-talk binding patterns, FM v2 schema, W view; native CLI; внешние — только семантика/опциональный ACP | сохраняет окно, native, права, опыт, Rust; переиспользует проверенные contracts; цена контролируема | нужно построить контроллер/журнал/минимальную память; ACP-край не «маленький» (у T3 412 КБ адаптера, у OpenHands 5 090 строк); старый код нельзя импортировать целиком | **полное**, если швы сделаны явно |
| **C. Собственная перепись** | всё с нуля | чистота/идентичность | 150k+ строк старого кода как ориентир; высокий риск повторить пять переходов; долго | полное, но цена/риск выше гибрида |

Полная перепись не является целью. Старый код — не обязательная архитектура, но и не «мусор»: он доказывает достижимость многих механизмов и даёт готовые contracts/fixtures. Гибрид — не «взять всё старое», а **взять проверенные швы и контракты, не тащить старые крейты/БД/демоны**.

### 5.3 Основной вердикт и альтернатива

**Основной вердикт — B, гибрид:**
1. **Свой тонкий Rust-хост Fractal**: окно/сессия/контроллер, canonical-журнал, SQLite-состояние, минимальная память; Rust — назначенный продуктовый слой. Это **наиболее прямой** способ одновременно сохранить «своё окно» и назначенный Rust-перенос; не единственный теоретически, но единственный без смены обязательного требования.
2. **Native-адаптеры dsh/Grok (Claude — позже)**: первый срез — **прямой CLI-binding**, уже доказанный старым кодом (`--profile headless`, per-turn patch, `--session-id`, stop tree). ACP — следующий транспорт, не первый: T3 подтверждает существование `dsh --profile acp`/Grok ACP, но на этом ПК профиля `acp` нет, live-проверки не было. Обещать ACP без проверки нельзя. Если ACP окажется непригоден, прямой CLI-binding сохраняет обязательные свойства: **transport не равен всей архитектуре**; теряется удобство session/cancel, а не окно/права/опыт.
3. **Переиспользовать как контракты/семантику, не как зависимость**: canonical-v2 (11 events/6 parts/7 forms), provider/model pair, archive-not-delete, secret sanitation, one-writer-per-thread, recovery; FM v2 atoms/offers/status/when; fc-bus letters/claims только когда появится фон; fc-hire worktree/территорию/расписку — для делегации; fc-graph — отдельно и позже.
4. **Внешние компоненты — по потребителю**: Graphiti-семантика для временных фактов (если появится), Moka/LangCache для exact cache собственных LLM-шагов, T3/OpenHands/acpx — как reference/опциональный ACP-sidecar, не как владелец loop.
5. **Не тащить**: весь старый `fc` (20 крейтов/шина/daemon/gate/land) и Rust FM-перепись (не собирается); MAF/Pydantic/ADK/DeepAgents как execution core; Mem0/LangMem/Letta как основную память.

**Разногласие с внешним fork f09 разрешаю явно.** f09 считает T3 ближайшим готовым **целым составом** — это верно для скорости/готовности/ACP. B выбран не потому, что A «хуже по коду», а потому что прямое требование пользователя — собственное окно Fractal и назначенный Rust-слой; A эти два свойства не сохраняет. Поэтому A — сильнейшая альтернатива, а не отброшенный вариант.

**Сильнейшая альтернатива — A (T3 Code как готовая оболочка/форк + Fractal sidecar).** Это единственный проверенный целый состав, который уже держит dsh и Grok через ACP, имеет session load/resume/cancel, права (4 режима), SQLite-историю и Windows-поставку. Она рациональна, если приоритет — быстрое окно/ACP и допустим T3-UX/TS-стек/телеметрия, а Fractal-опыт/права/currentness выносятся в sidecar. Условия: принять форк/брендинг T3 и его beta-темп; отключить/учесть телеметрию; не выдавать projections за полный журнал; проверить dsh ACP на этом ПК. Иначе A даёт фасад без обязательной семантики.

**OpenHands (A2)** — существенная альтернатива только если Python-host допустим и окно Fractal строится отдельно; его `request_permission` авто-одобряет ACP-права, поэтому без патча он несовместим с правами Fractal.

**Отсеиваются:**
- **C (полная перепись)** — не самостоятельная цель; старый код/прототипы дают слишком много для гибрида; цена/риск выше.
- **Весь старый FC/FM** — исторический срез, drift, 20 крейтов, не собираемый Rust FM; это не «готовая основа».
- **Pi** — исполнитель, не host (ACP/прав нет; p2 — прототип).
- **Framework как execution core** — подменяет native loop, конфликтует с обязательным сохранением native возможностей.
- **Graphiti/Mem0/LangMem как основная память** — не закрывают U18/U19/U20/code graph/bus/права; цена/telemetry/внешняя модель.

### 5.4 Синергия и полная цена

**Что переиспользуется совместно:**
- canonical-v2 contract — один источник для UI, журнала, replay, обучения и наблюдения; это главный синергетический актив.
- FM v2 `atoms/offers/status/when` — один источник для подачи, provenance, исхода; не второй «knowledge graph».
- `fc-talk` bindings/mappers + W fixtures — один адаптерный слой для dsh/Grok/Claude.
- `fc-bus`/`fc-hire` — только при появлении фона/делегации; не тащить в первый срез.
- `fc-graph` — отдельный code-граф; не сливать с памятью/шиной.
- Кэш — отдельный слой собственных LLM-шагов; не «память» и не «вердикт».

**Полная цена (диапазоны, не измерения):**

| Статья | Гибрид B | Готовая A | Перепись C |
|---|---|---|---|
| Свой код первого среза | ~25–40k Rust LOC (окно/контроллер/журнал/адаптер/память/тесты) | ~8–15k TS/glue + sidecar | ~80–150k LOC |
| Интеграция/миграция | средняя: новые швы, старые контракты | средняя/высокая: чужой state/loop, sidecar | высокая |
| Лицензии/зависимости | Rust/Slint/SQLite + опциональные MIT/Apache | T3/Electron/Node + зависимости | свои |
| Эксплуатация/поддержка | свой Rust + native CLI | два стека (TS/Electron + sidecar) | свой Rust |
| Токены/проверки | контролируемы; scope/бюджет | выше: чужой контекст/loop | контролируемы, но дольше |
| Поиск/обучение политики | возможен позже (GEPA/ACE), 100–500 evals + task set | чужой evaluator/loop | свой task set, дольше |
| Внимание пользователя | среднее: scope/expand trace | ниже: привычный T3 UX, но sidecar | высокое: новый UI/права/опыт |
| Риск/обратимость | средний; швы явные | средне-высокий: lock-in/telemetry/чужой loop | высокий/долгий |

Дешевизна не компенсирует нарушение обязательного свойства: A дешевле к окну, но может не сохранить native/права/опыт; C «чище», но дольше и рискованнее.

### 5.5 Память: рекомендуемый состав

**Store — SQLite + схема FM v2, почти как есть.** `atoms(key, scope, gist, when_tags, status, source, evidence, counters)`, `sessions`, `turns`, `events`, `offers(delivered, delivered_seq, outcome, outcome_strict, badge)`, `inbox`, `mailboxes`, `session_marks` уже различают «показано / взято / исход / подтверждение» (`fm-store/src/schema.rs:13–90`). Это готовая машинерия U19, её не надо изобретать.

**Три правки до первого среза:**
1. **Provenance структурой**, а не одним свободным `source`: роль (наблюдение/сообщение/вывод/гипотеза), producer, версия, ссылка на evidence. Иначе `source` смешивает типы и не отвечает на «почему это актуально».
2. **Окно применимости + типизированные рёбра**: `valid_at/invalid_at/expired_at`-подобные поля и разные правила удаления для «поддерживает / противоречит / происходит-из». Это переносит семантику Graphiti, не зависимость.
3. **FTS — предлагаю external content**, а не вторую копию текста; в текущей схеме (`schema.rs:33`) стоит обычная fts5-копия, это **правка, а не факт** — иначе удаление/актуализация расходятся.

**Чего не делать:** не заводить вторую сущность `episode` — в FM эпизод является процедурой над `turn`+`offers`; не сливать code graph, knowledge/provenance и bus в один «atlas»; не брать Graphiti/Mem0/LangMem как основную память — они не дают code graph, bus, прав и U20, а их «граф» — факты о мире. Graphiti остаётся **семантическим образцом** (битемпоральность, `add_episode(reference_time)`, invalidate-not-delete, `remove_episode` с опорой на другие эпизоды), не зависимостью. Если временные факты о мире понадобятся — Graphiti+Neo4j/FalkorDB с отдельной ценой (сервер, LLM на ребро/дедуп, telemetry, лицензия бэкенда) и с пониманием, что удаление пересобирает summary моделью, а не стирает.

**Кэш** — только для собственных LLM-шагов Fractal (извлечение, классификация, эмбеддинг), не для native chat: контекст native-сессии собирает провайдер. Ключ = hash(вход + prompt version + model), TTL + single-flight; semantic cache для «ответов по памяти» запрещён, потому что обходит статус/провенанс. RedisVL `refresh_ttl_on_hit=True` по умолчанию продлевает устаревшее — если брать, явно выключать. Любая проверка кэша/памяти — warm/cold и независимые пробы; попадание/совпадение не доказательство качества или актуальности.

**Минимальный проверяемый опыт** (f15): один переход fail→edit→pass → один atom `source=transition-auto` с `evidence.fail_event/ok_event`; одно `additionalContext` + `offers(delivered=1, delivered_seq=<event id>)`; повторный отказ → `red`, успех → `green`. Критерий: pinned-правило реально попало в следующую подачу и outcome перекрасился. Нельзя обещать «модель прочитала/применила», причинную пользу, перенос между хостами и паритет DSH↔Claude Code.

### 5.6 Пользовательские развилки

1. **Своё окно/Rust vs готовое окружающее приложение.** Если пользователь готов принять T3/OpenHands-окно и sidecar — A быстрее; если окно/идентичность обязательны — B. Это существенная развилка, не техническая деталь.
2. **Постоянные права/auto-pin.** Старый код имел auto-pin/stream-пути; 11.11 не даёт нового решения. Для первой реализации — только candidate + явный owner/judge; permanent pin/auto-pin не включать без отдельного решения.
3. **Область удаления/копий.** `forget` atom+FTS не покрывает logs/copies/summaries/native context; для первой реализации — явная область + negative test; полная политика U18/U20 — отдельное решение.
4. **Grok.** Доступность/лимиты не подтверждены; первый срез — dsh; Grok — после сигнала пользователя, не по календарю.
5. **Полнота архива.** Если архитектор требует формально полный проход — нужен адресный добор §2.3; иначе инженерный вердикт можно принимать отдельно, но часть «полный архив» остаётся частичной.

---

## 6. Глубина и конфигурация: адаптивный контракт, не скалярная ручка

### 6.1 Вывод

**Отдельная скалярная «ручка глубины» (0–3, quick/deep, low/high) не нужна и не доказана.** Нужен **один адаптивный policy-contract**: критерий достаточности → минимально достаточный старт → расширение только при провале проверки/обнаруженном пробеле → записанный trace и стоимость `C/C_min`. Максимум — два preset как **параметрические оболочки одного контракта**, не как разные архитектуры и не как обещание качества.

Причины:
- скалярная ручка была бы **prompt-only**: нет reader/enforcement/наблюдаемого эффекта, кроме текста; её нельзя проверить;
- она **смешивается с effort**: официальная документация Claude прямо говорит, что effort меняет «depth» и что при low модель чаще пропускает поиск/раннюю остановку/проверку; называть ещё одну ручку «глубиной» — значит повторять коллизию;
- она повторяет ошибку `mode=creator|standard`: имя есть, доставки/эффекта нет;
- пользователь сомневается в глубине именно потому, что прошлые «уровни» не имели наблюдаемого результата. Правильный ответ — не новый уровень, а **видимый критерий достаточности и trace расширения**.

Что пользователь получает: не «процент качества», а видимые `requested/delivered/observed`, число расширений, какие файлы/источники/альтернативы проверены, что осталось непокрытым и сколько это стоило. Это можно проверить и оспорить.

### 6.2 Внешняя первичка: что реально даёт эффект

| Механизм | Точный пин/лицензия | Что делает | Что не доказано/цена |
|---|---|---|---|
| E3 «Do AI Agents Know When a Task Is Simple» | arXiv 2607.13034; код `eejyin/Do-AI-Agents-Know-…`; **лицензии в repo root нет (404)** | Estimate→Execute→Expand; cost `C=α·latency+β·tokens+γ·calls+δ·files`; ACRR=(C−C_min)/C_min; 121 задач: 100% success, −85% cost, −91% tokens, −92% files; парафразы роняют estimator 85,1→66,9%, но success 100%, cost +8,7% | Успех несёт **Expand**, не estimator; MSE-Bench — контролируемый симулятор, не deployed agent; лицензия неясна; перенос на Fractal не измерен |
| BATS | arXiv 2511.17006; `google-research/budget-aware-agent`; COLM'26 | Budget Tracker + budget-aware planning/self-verify/re-plan/hybrid TTS; реальный код | Данные gated; нужны Serper/Jina + LLM judge; лицензия не указана; «not officially supported» |
| SPLIT | arXiv 2610.23255 | Точная формула allocation + empirical Bayes по малому labelled pilot; 7 benches/26 models/175 systems, 0,02–0,8 pp от hindsight-optimal; fixed rules теряют ≥2,5 pp | **Код не выпущен**; нельзя взять как зависимость |
| GEPA optimize_anything | arXiv 2605.19633; `gepa-ai/gepa`; MIT | Ищет любой text artifact против evaluator; 100–500 evals | Цена — evaluator, не оптимизатор; без evaluator нет петли |
| DSPy GEPA / LangMem / ACE | DSPy MIT; LangMem 0.0.30 MIT; ACE arXiv 2510.04618, `kayba-ai/agentic-context-engine@2a4a23d` MIT | DSPy GEPA — тот же алгоритм через adapter; LangMem — 1–10 LLM-call proposer без held-out; ACE — generator/reflector/curator playbook, Browser-Use 30→100%, 38,8→6,9 steps (n=10) | DSPy не независимое подтверждение; LangMem effect не измерен; ACE prompt-level, n=10 |
| HarnessFlow | — | **Не является harness-search**: это coding-workflow pack для codex/claude/copilot, без paper/evaluator | Из кандидатов **снять**; прежняя RECON-запись была неверной |
| Native Claude | официальные docs | effort low..max — **behavioral**: low чаще пропускает search/раннюю остановку/проверку; task budgets — advisory, min 20k, нет `task_budget` в usage, не поддержаны в Claude Code | Effort уже двигает investigation/verification propensity; budget не enforced |
| Native Codex | официальные docs | `features.rollout_budget` (в разработке, off by default), `model_reasoning_effort`, `plan_mode_reasoning_effort`, compaction | Не готовый Fractal-контроль; rollout_budget не проверен |
| Native Grok | installed docs 1.0.77 | plan mode = permission/phase (писать можно только plan.md), `subagents.max_depth` default 1, `/goal --budget` с adversarial verification | Это recursion/autonomy/budget, не work scope |
| DSH | Service catalog 11.11.2026 | `goals`, `planMode` (set→committed|queued|cancelled|noop), `compaction`, `tokenMeter`, `subagents.resolveMaxDepth`; effort — в ModelSelection | **Нет service/key для depth/thoroughness/budget**; всё придётся строить как contract/инструкцию |

**Вывод по внешнему слою.** Готового «depth service» нет ни у одного native/ACP; E3 даёт лучшую модель (Expand по провалу проверки), но без лицензии и на симуляторе; GEPA/ACE могут искать политику, но требуют evaluator и 100–500 прогонов; SPLIT не имеет кода. Поэтому первый контракт должен быть маленьким и проверяемым, без обучения и без обещания causal benefit.

### 6.3 Предлагаемый контракт (не installed config)

```yaml
# Fractal work_scope contract — ПРЕДЛОЖЕНИЕ, не schema продукта и не live config
work_scope:
  version: 1
  start: minimum_sufficient       # не «quick»: минимальный набор, который может ответить
  sufficiency:
    criteria:                     # что должно быть установлено до зависимого ответа
      - substantial_question_answered
      - decisive_sources_checked
      - material_alternatives_considered
      - negative_cases_checked
      - uncovered_recorded
    evidence: [quote_or_path, check_or_observation]
  expand:
    trigger: [verification_failure, contradiction, uncovered_criterion, user_correction]
    max_rounds: 1                 # 1–2; больше — отдельное решение
    stop: [criteria_met, budget_exhausted, no_new_evidence]
  trace:                          # наблюдаемый reader
    expand_count: int
    files_or_sources_opened: int
    criteria_met: [..]
    uncovered: [..]
    cost: {tokens, tool_calls, wall_clock}
    cost_ratio: C_over_Cmin       # диагностика, не KPI и не oracle
  separation:
    effort: native                # не трогаем
    verification: existing_checks # не трогаем
    delegation: native_subagent   # не трогаем
    context: native_compaction    # не трогаем
    autonomy: native_goal         # не трогаем
```

| Параметр | Что регулирует | Кто выбирает | Reader/enforcement | Что видит пользователь | Чем подтверждается применение |
|---|---|---|---|---|---|
| `start` | минимальный достаточный набор | политика (auto) / пользователь (declared) | контроллер; native prompt/task contract | «начат с минимального» | `turn.start.work_scope.requested`; diff инструкции |
| `sufficiency.criteria` | что должно быть установлено | политика/пользователь | контроллер + проверка перед финалом | список критериев/что закрыто | `turn.end.observed.criteria_met` |
| `expand` | когда расширять и сколько раз | контроллер по сигналу | контроллер; native plan/goal — substrate | «расширено N раз, причина» | `expand_count`, `trigger` |
| `trace` | наблюдаемый охват/стоимость | контроллер | контроллер/журнал | файлы/источники/стоимость/непокрытое | `turn.end.trace`, usage |
| `cost_ratio` | диагностика C/C_min | контроллер | контроллер/анализ | отношение/дельта, не «качество» | trace + baseline |
| `separation.effort` | native reasoning | пользователь | native patch | отдельно | `turn.start.effort` |
| `separation.verification` | checks | политика/задача | существующие checks | отдельно | check log/verdict |
| `separation.delegation` | subagents | native policy | native | отдельно | subagent config/records |

**Как это читается/применяется:**
- Контроллер сессии хранит contract revision, начинает с minimum_sufficient, фиксирует `requested` (criteria), добавляет короткий instruction block в task contract/prompt, а после проверки пишет `observed` trace.
- `expand` срабатывает **только по сигналу**: провал проверки, противоречие, непокрытый критерий, correction. Если сигнала нет — не расширять; это защита от «глубины ради глубины».
- `cost_ratio` — диагностика. Без `C_min` oracle (у E3 был симулятор) нельзя обещать точную экономию; можно сравнивать две политики на одном наборе задач.
- `effort`, `verification`, `delegation`, `context`, `autonomy`, `budget` остаются своими механизмами; contract не расширяет права/бюджет.

**UI-минимум (если нужен явный контроль):** не слайдер «глубины», а `Scope: Auto / Declared…`; `Declared` раскрывает редактируемый список obligations/criteria. Это не «quality preset» и не два профиля. Два preset допустимы только как skins одного contract (разный набор criteria), без обещания, что один лучше; как основной выбор не рекомендую.

### 6.4 Mapping и наблюдаемость

| Слой | Как доставить | Что считать `delivered` | Что считать `observed` | Что не обещать |
|---|---|---|---|---|
| dsh | instruction block/task contract; native effort — patch; plan/goal — substrate | блок реально в prompt/инструкции; `turn.start.work_scope` | trace расширений/критериев/стоимости; `turn.end` | что native «понял глубину» или что effort равен scope |
| Grok | тот же блок; plan mode — отдельно; effort — native flag | блок в prompt; revision | trace/критерии | что plan mode = depth |
| ACP/другая оболочка | только через task/instructions; стандартного поля нет | `delivered=unsupported/unknown`, если нет канала | trace со стороны контроллера | что ACP сам применил depth |
| Fractal journal | `work_scope` в `turn.start/turn.end`; не ломать 11 events | requested/delivered | observed/cost/uncovered | эффективность/пользу без проверки |
| UI | Auto/Declared; expand trace; uncovered | выбранный contract | наблюдённый trace | «качество %»/«глубина 3» |

**Смена/продолжение/вкладки.** Изменение contract относится к следующему принятому prompt; UI показывает выбранное и действующую revision. Mid-turn — только явное безопасное применение, иначе `pending`. Продолжение/resume не переписывает прошлый snapshot. У каждой primary-вкладки свой contract; scoped children наследуют/сужают, не расширяют права/бюджет.

**Сбой/unknown.** Нет verification signal → expand не срабатывает, и это честно видно (`expand_count=0`, `uncovered`). Бюджет исчерпан → partial, не «достигнута глубина». Native игнорирует блок → `delivered=unknown`. Нельзя выдавать `requested` за `delivered`.

### 6.5 Дешёвый различающий сценарий (не выполнялся)

- **Положительный:** ответ лежит в одном уже названном файле среди 39 тематических decoys; minimum-sufficient должен открыть 1–2 файла, expand=0, ответ верный.
- **Близкий отрицательный:** названный файл устарел, истина — на один import-hop дальше, первый ответ правдоподобно неверен без сигнала проверки; minimum-sufficient отвечает неверно, contract расширяется ровно один раз до 2–3 файлов, expand=1.
- **Контроль effort:** та же пара на двух уровнях effort. Если набор файлов не меняется, а только токены — scope делает не то, что effort; если набор трекает effort — это clone effort.
- **Сбой:** нет сигнала проверки → expand не срабатывает; это должно быть видно, а не замаскировано «глубиной».

Сценарий требует локального task set с minimum-sufficient oracle (E3 — 121 задача; GEPA — 100–500 evals). В DSH-07 он только спроектирован, не запускался.

### 6.6 Что не утверждать

Не утверждать: causal benefit глубины; «больший preset лучше меньшего»; необходимость скалярной ручки; два профиля как закон; что native effort — это depth; что ACP/DSH имеют готовый depth-контроль; что contract можно включить без task set/verification signal. Всё это — гипотезы/будущие проверки.

---

## 7. Кандидат первого реализационного результата (рекомендация, не реализация)

### 7.1 Полезное поведение

Пользователь в одном окне Fractal ставит задачу dsh, видит упорядоченный поток текста/инструментов/статусов, может остановить и продолжить ту же логическую задачу, а после успешного перехода «упало→правка→прошло» получает один проверяемый опыт, который подаётся в следующей задаче и может быть удалён. Это проверяет самые рискованные швы: native events, session continuation, stop, work scope, experience delivery — без полной шины/графа/делегации.

### 7.2 Ограниченный состав

- **Окно:** одна вкладка, лента частей, композер, stop, история; можно начать с W step2/Slint-исходников, но без переноса всех панелей.
- **Контроллер:** Rust-сервис `fractal-talk` (или модуль) с canonical-v2 журналом; SQLite/meta/index; один writer на thread.
- **Адаптер:** только dsh CLI; per-turn patch provider/model/effort; `--session-id` resume; stop tree; canonical mapper.
- **Память:** SQLite FM v2-подобная схема; 1 тип атома (transition rule) + provenance/status/when; capture одного перехода; delivered/outcome; delete atom.
- **Work scope:** `Auto / Declared` (явные criteria) как instruction block + `turn.start/end` поля; без native config и без скалярного уровня.
- **Проверки:** canonical fixtures, mapper tests, resume/stop, scope delivery, memory capture/delivery/delete; negative cases.
- **Вне первого среза:** Grok/Claude, фон/hire, полная шина/рефлексы, code graph, codebox, auto-pin, установщик, миграция старых данных.

### 7.3 Входы/артефакты

Вход: один установленный dsh, один тестовый repo/задача, модель/effort, scope. Артефакты: canonical `events.jsonl` + meta/index; SQLite с atom/offer/outcome; diff/лог stop; тест-лог; скриншот окна; отчёт о покрытии сценария.

### 7.4 Критерии приёмки (положительные)

1. **Поток:** отправка → `message.add(user)` до native start → `turn.start` с фактическими provider/model/effort/session → части text/tool в правильном порядке (два tool с одинаковым именем — разные call_id) → ровно один `turn.end`; usage/context не выдуманы.
2. **Stop:** stop во время tool → процесс/дерево остановлено; открытые части `cancelled`/`incomplete`; частичный результат сохранён; повторный запуск не дублирует side effects.
3. **Resume:** новая native session/попытка продолжает ту же логическую задачу; старый native session id не приписывается чужой сессии; `unknown effect` виден.
4. **Work scope:** запрошенные `Declared` criteria доставлены в prompt; `turn.start.work_scope.requested` и `turn.end.observed` различаются; при игнорировании — `delivered=unknown`.
5. **Опыт:** fail→edit→pass даёт atom с provenance/status/when; следующая задача получает его; outcome записан; `forget` удаляет atom/FTS, и повторный recall/подача его не возвращает.
6. **Наблюдение:** UI различает живость/прогресс/результат/устаревание; не показывает фейковую активность.
7. **Права:** tool, требующий записи/сети, при слове `none/place` получает deny/ask по policy; отзыв права в следующем ходе не превращается в allow; в журнале виден субъект/действие/цель/решение. Глубина/scope не расширяют права и не отменяют deny.

### 7.5 Отрицательные случаи

- malformed/unknown native event → `unknown_count`, поток не рвётся, нет вымышленного виджета;
- native session не resume → честный отказ/новая сессия, не тихая подмена;
- stop до старта → `refused` без фиктивного start/assistant;
- диск/журнал недоступен → `JOURNAL_IO`/failed, не «сохранено»;
- atom quarantine/retired → не подаётся; candidate не выдаётся за закон;
- delete → не возвращается из FTS/offers/summaries (в пределах заявленной области);
- scope unsupported → `delivered=unknown`, не «применено»;
- два tool с одинаковым именем → разные части, результат не приклеен по имени.

### 7.6 Неизвестные и условия расширения

Неизвестно: точное поведение установленного dsh при `--patch`/resume/stop; Windows process tree; полнота native events; реальная цена scope; совместимость W step2 UI с новым контроллером. Достаточная проверка — этот срез на одном реальном repo, с логами и отрицательными cases; live-пилот не входит в DSH-07. Расширение: Grok, фон/hire, code graph, cache/classifier, установщик — только после приёмки среза и отдельного решения.



---

## 8. Физические долги: итог

### 8.1 Windows

Разрешённые корни §4.2 приведены к поимённому остатку; broad wipe не было. Подробности и хеши — `evidence/cleanup.md`; сырые снимки `cleanup-before.json`/`cleanup-after.json` остаются рабочими и в Git не входят.

| Корень | До | После | Что оставлено и почему |
|---|---:|---:|---|
| `control-dsh04` | 41 / 843 505 B | 12 / 122 520 B | `topstickies-return` — уникальные пользовательские заметки; приложение удалено ранее по слову пользователя |
| `control-dsh05` | 25 / 76 972 396 B | 39 / 3 417 964 B | `working-20261110` (защищённый baseline 7/7), `r5-dsh05-inv` (R5 primary, перенесён из TEMP), `added-v3.tsv` (манифест) |
| `control-dsh06` | 13 / 51 507 B | 2 / 8 819 B | `r5-evidence.txt`, `r5_verify.py` — R5 primary; observer/checkpoint/логи удалены |

- `working-20261110`: 11 файлов / 40 117 B; 7/7 SHA по `expected-SHA256.txt` **до и после**.
- Приватный архив `fractal-preserved-20261109.zip`: 384 381 577 B, SHA256 `e177a0dc296b2be5551ffb81edf48568b5f8a3e61753876496656e10b7d6b6f1` — не изменён.
- Три git bundle из `control-dsh05/bundles` проверены в приватном архиве байт-в-байт (`c3f380…`, `c0e6d4…`, `ca2edb…`); `%TEMP%\dsh05-inv` перенесён, не потерян.
- `C:\dsdev`, live dsh, сессии/креды, текущая рабочая копия, другие проекты — не трогались.

### 8.2 Git refs

- 13 старых remote refs удалены с `--force-with-lease` на полный expected HEAD; все были предками `dev` (0 уникальных commits), кроме специального `dsh/parallel-prep`, где 3 blob SHA совпали с заданием и локальными копиями.
- Сохранён 1 ref: `work/candidate-audit-20261110` (`8eb347b`) — живая ветка архитектора/публикации, сдвинулась во время аудита (PR #17). Это не старый остаток.
- После уборки (на тот момент): `dev` `83b4940`, `main` `56a0336`, `work/candidate-audit` `8eb347b`; других heads нет. После push этой сдачи добавится `dsh/engineering-audit-20261111` — это ожидаемо, не остаток.
- Подробности/команды — `evidence/git-refs.md`.

### 8.3 Что физически не закрыто

- `work/candidate-audit` — живая ветка; удалять только после явного подтверждения архитектора.
- `topstickies-return` — пользовательские заметки; если пользователь подтвердит, что они не нужны, остаток можно снять.
- `r5-dsh05-inv`/`r5-evidence` — R5 primary с принятым пределом; не пере-аудировались (это не новое поручение).
- Облако/Library/личные указатели этой локальной сдачей не очищались и не объявляются очищенными.

---

## 9. Проверки, границы и новые факты по каноническим ID

### 9.1 Что проверено

| Проверка | Результат |
|---|---|
| Размер/SHA256 ZIP | 322 037 242 B / `8edf109e…` — совпало |
| Распаковка/`SHA256SUMS.json` | 8 287 файлов / 617 569 882 B; 8 286/8 286, 0 mismatch/missing |
| Вложенный BASE-373 ZIP | 6 542 583 B / `ff871cf3…`; 305 entries; `.contents` 319 файлов |
| `FILE-INDEX`/`ALIASES`/`EXCLUSIONS` | 8 269 / 42 554 / 15 228; разобраны |
| Git ancestry/refs | 14 кандидатов проверены; 13 удалены с lease; 1 сохранён |
| `working-20261110` 7/7 | до/после cleanup — 7/7 |
| Приватный архив | SHA256 до/после — `e177a0dc…` |
| `tools/repo_check.py` | `ok — 12 active documents, 61 relative links, 2 anchors, 21 hash records checked` |
| Продуктовый runtime | **не запускался**; старый код/сборки/тесты/native CLI/провайдеры/Grok — нет |
| Внешние источники | только чтение GitHub/docs по пинам; ничего не установлено |

`repo_check` — формальная проверка дерева/ссылок, не семантическая приёмка и не runtime. Она не заменяет проверку фактов и не доказывает пользу.

### 9.2 Границы доказательства

- **Нет текущего runtime Fractal.** Новый repo — документы/каталог; старый `fc`/FM — исторические срезы. Все выводы о поведении — статические/по коду/по отчётам, если не сказано иное.
- **Нет live-проверки dsh ACP/Grok ACP.** T3-док говорит о `dsh --profile acp`; на этом ПК профиля `acp` нет. Первый срез — прямой CLI-binding, не ACP.
- **Нет стенограмм чата.** Пользовательские слова в архиве — дайджесты; дословные 11.11 — только в design/items (current-conversation).
- **Нет причинного доказательства обучения.** Python FM цепь замкнута статически, но baseline с/без опыта, «модель прочитала/применила», перенос между хостами — не доказаны. Rust FM не собирается.
- **Медиа/сцены — фикстуры.** Дизайн окна подтверждён, работоспособность/Windows — нет; 3 fault-сцены отсутствуют.
- **Внешние пины** — first-party repo/docs, но не запуск; dsh ACP, Grok ACP, T3/OpenHands Windows/права — непроверены.
- **Полный архивный проход не закрыт** (§2.5, `evidence/coverage-summary.md`).

### 9.3 Новые факты/исправления для сведения архитектором (по ID)

Не редактируя канонический свод, фиксирую дельты; архитектор решает, куда их свести:

1. **`EXP-FM-CAPTURE` усилен:** `auto_pin_after=3` — действующий default, третий повтор сам делает `pin(source="transition-auto")` (`capture.py:565–593`, `config.py:63`). Это не «мог», а текущее поведение старого Python-слоя.
2. **`EXP-FM-STATUS-served` уже, чем код:** served ставится не только bridge, а любым emit при `reads_*` + damping; `delivered DEFAULT 1` в схеме. Нужно уточнить формулировку.
3. **`EXP-FM-ACCEPT-PARTIAL` частично устарел:** «JSON-string» неверно — `set_atom` нормализует when (`store.py:590–591`); порядок set_atom→accept сохраняется, результат accept игнорируется.
4. **`EXP-FM-HOST-DELIVERY` подтверждён буквально**, но **`EXP-DELIVERY` не выполнен**: никто не подтверждает input; `fc-talk` ставит delivered до spawn и не отзывает при провале (`talk.rs:210` vs `:221,235`).
5. **`CTL-CAPABILITY-ASSET-GAP`:** богатая Capability (judge/attenuate/reissue/charge/budget/expiry) — код без production caller; `place::carry` — API без caller; `stop_subtree` закрывает bus-записи, но физического kill в этом теле нет.
6. **`CTL-GRAPH-ASSET`:** code graph реален (scan→tree-sitter→SQL→docs→stamp→query/MCP), но knowledge/provenance graph — отдельный и не общий; `fc-graph` не надо сливать с памятью/шиной.
7. **`EXP-RUST-REMAINDER`:** Rust FM-перепись полна по модулям, но **не собирается**: `fm-wire/src/lib.rs:14` mod hook без `hook.rs`; `fm-cli/main.rs:18` mod docs без docs.rs; `hook.rs` исключён как secret-signature. «Один писатель» — декларация, Rust `fm-store` пишет тот же `fractal.db`.
8. **`SESSION-WORK:*`:** исторический `mode=creator|standard` — не глубина; в `Binding::Plan` его нет; depth в композере никогда не было. 11.11 — новое требование, не восстановление.
9. **`PRODUCT.WINDOW-SESSION` историческая опора слабее, чем кажется:** окно Р1–Р26/каталог решений — авторские требования/дизайн, не все приняты; «система полна без окна» и «окно — бэклог» сосуществуют; «один активный ход на окно» — дизайн-развилка, не решение пользователя; 11.11 говорит о нескольких primary-вкладках.
10. **`PRODUCT.SC1/373`:** 373/373 — наличие записей, не полнота; 3 блокера статусов; 111/373 evidence; 171 note обрезаны; реестр r1 без вердикта; все 7 зональных dsh-logic ревью — ВОЗВРАТ, 10 «перепись с реструктуризацией», 4 «точечно», ни один не рекомендовал «с нуля».
11. **`RECON:policy-evolution`:** HarnessFlow — не harness-search, а coding-workflow pack; снять с кандидатов.
12. **`EXP-RUST-PORT`:** направление подтверждено, но «один exe/embedded SQLite» — историческая конструкция, не весь scope; FM Rust — частичный и не собирается.
13. **`CACHE-HISTORY:*`:** GateCache — build/lint/fmt, не verdict; `test` всегда свежий; lookup только по размеру и hardlink-порча — исторические дефекты; не переносить статус «работает».
14. **`METHOD-CONFIG-CONTRACT`:** DSH не имеет service/key depth/thoroughness/budget; effort — в ModelSelection; plan/goal/compaction/subagents — отдельные. Пакет глубины должен жить в task contract/контроллере, не в native config.

---

## 10. Что осталось, условия приёмки и решения пользователя

### 10.1 Незакрытое

1. **Полный архивный проход** — частичный (§2.5). Для закрытия нужен адресный добор: BASE `plan-input`/`remaining-v2-reviewer`/Z06; CURRENT `fc-journal/gate/land/janitor/verify`, `audit/review` тела, `fc-view/state`; PC `fractal-map/logs|review`, `fractalcode/dev/архив`; WORKSPACE checks/договоры/медиа-выборка; 664 изображения (9 mp4 f17 уже декодировал — содержание не архитектурное).
2. **Продуктовый runtime** — не начинался; первый срез (§7) — рекомендация, не реализация.
3. **Глубина** — контракт (§6) не установлен, не проверен; нет task set/oracle.
4. **Внешние альтернативы** — T3/OpenHands/dsh ACP/Grok ACP не запускались; лицензии/telemetry/Windows — ограничения.
5. **Физические остатки** — `work/candidate-audit` (живая ветка), `topstickies-return` (заметки), R5 primary; облако/Library не чищены.
6. **Память** — Python FM static chain, Rust не собирается; causal benefit не доказан; provenance/currentness в коде слабее, чем в своде.

### 10.2 Условия приёмки

- **Физическая часть:** принять отдельно удаление 13 refs + Windows cleanup, проверив `evidence/git-refs.md`/`cleanup.md`; `work/candidate-audit`/R5/TopStickies — named remainder, не «забыто».
- **Инженерная часть:** принять отдельно вердикт B/альтернативу A/пакет §6/кандидат §7; не требовать устранения всех неизвестных (runtime остаётся неизвестным).
- **Архивная часть:** либо принять частичный охват с явной пометкой, либо выдать адресный добор §10.1; нельзя одновременно считать «полный проход закрыт» и принимать нечитанное.
- **PR:** оставлен в dev для приёмки/интеграции; не мержить автоматически; NEXT/OBLIGATIONS/design не переписаны.

### 10.3 Решения пользователя/архитектора

1. Своё окно/Rust (B) или готовая оболочка T3 (A) — существенная развилка.
2. Постоянные права/auto-pin: включать ли permanent pin/машинный auto-pin или только candidate+owner.
3. Область удаления/копий: что считать U18/U20 в первой реализации.
4. Полнота архива: принимать partial или добирать §10.1.
5. Grok: когда/если доступен; не по календарю.
6. Первый результат: подтвердить срез §7 или сузить/расширить.

---

## 11. Evidence index

В Git (рядом с RESULT):

| Файл | Что содержит |
|---|---|
| `evidence/archive-identity.md` | размер/SHA, состав, aliases, exclusions, вложенный ZIP |
| `evidence/archive-manifest.tsv` | 8 287 путей + bytes + SHA256 + ext + top |
| `evidence/archive-coverage.jsonl` | 30 материальных семейств: files/bytes/status/reader/note |
| `evidence/coverage-summary.md` | точный охват, что прочитано/машинно/не читано, вердикт |
| `evidence/cleanup.md` | Windows до/после, protected baseline 7/7, остатки |
| `evidence/git-refs.md` | 14 refs, fresh HEAD, ancestry, special blobs, удаление/сохранение |
| `evidence/external-sources.md` | внешние пины/лицензии/границы, 21 URL |
| `evidence/recon-dispositions.md` | судьба 27 ключей `RECON:*`, пропуски семейств |
| `CHECKPOINT.md` | состояние для продолжения этой же r2 после сбоя |
| `evidence/fork-index.md` | 16 fork: зона, охват, граница (рабочие отчёты удалены) |

Рабочие (не входят в Git; удалены до сдачи): `dev/dsh07/{corpus,inventory.tsv,fork-reports,refs,cleanup-*.json,cleanup.ps1,FORK-CONTEXT.md}`. Fork-отчёты f01–f17 (f14 — продолжение f04) использованы как рабочие свидетельства; в сдаче остаются только сведённые факты и компактные evidence.

---

**Итог.** DSH-07/r2 даёт: проверенную идентичность корпуса; частичный, честно ограниченный содержательный проход; независимый инженерный вердикт «гибрид B» с существенной альтернативой A (T3) и отсевом C/framework/whole-old; адаптивный work-scope contract вместо скалярной глубины; кандидат первого вертикального среза; выполненную поимённую уборку 13 refs и Windows-корней с сохранением защищённого. Не даёт: полного архивного прохождения, продуктового runtime, live-проверки ACP/Grok и причинного доказательства памяти — это названо адресно и не замаскировано.
