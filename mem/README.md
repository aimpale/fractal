# Fractal/mem — автоматическая память на Rust/SQLite

Этот каталог — самостоятельный модуль Fractal/mem: библиотечное ядро `fractal_mem` и
исполняемый вход `fractal-mem`. Он не является портом семи старых крейтов и не
восстанавливает старую грамматику атома. Модуль реализует проверяемую основу:
автоматический capture → recall → bounded delivery → observed outcome → correction /
retraction / forget, с проектным scope по умолчанию.

## Границы и запуск

- Rust edition 2024, MSRV 1.92.
- `rusqlite 0.40.2` с `bundled`/`hooks` (фактический `libsqlite3-sys 0.38.2`, SQLite 3.53.2); hooks ограничивает SQL работы private preflight по времени.
- `serde 1.0.229`, `serde_json 1.0.154`, `sha2 0.10.9`; существующий `tempfile 3.27.0` используется и production staging, без новой установки.
- Продуктовая запись — только в явно выбранный новый дом. По умолчанию CLI берёт
  `%LOCALAPPDATA%\Fractal\mem\store.db`; для проверок используйте `--db` и дом
  `C:\Users\admin\fractal\dev\mem-runtime`. Старые `~/.fractalmem` и реальные
  старые базы не открываются и не импортируются автоматически.
- Отдельного daemon, шины, графа, embeddings/reranker и Python в продуктовой
  логике нет.

Новый safety состав09d0aa проходит единый gate текущего [execution](../execution/README.md).
Ancestor7d6b8:98tests/1costignored/release/5CLI smoke; Root12 independent checks
сохранности DB/WAL/SHM, correction и forget snapshots. Последняя redaction-дельта
не получает эти результаты автоматически; итог — текущая Root приёмка в NEXT.
Сборки всех модулей используют один назначенный target/писателя, не отдельную
полную копию кэша для каждого worktree. Старые команды ниже — пример отдельного
standalone использования; в активном ходе target берётся из task/STATE.

```powershell
cargo build --release --locked --manifest-path mem/Cargo.toml `
  --target-dir C:\Users\admin\fractal\dev\build-cache\rust
$memCli = 'C:\Users\admin\fractal\dev\build-cache\rust\release\fractal-mem.exe'
& $memCli init --db C:\...\mem-runtime\store.db --json
& $memCli remember --db ... --project C:\work\p --text "..." --json
& $memCli recall --db ... --project C:\work\p --query "..." --json
```

Библиотечный вход для хоста — `HostSession` (см. `src/host.rs`): `prepare(prompt)`,
`started()` только после реального старта native turn, `assistant`/`tool` по
фактическим событиям, `finish(outcome)` после завершения. `started` не вызывается
до подтверждения native-старта; запись в stdin и успешный RPC send не являются
подтверждением. Без ACK `finish` фиксирует `unknown/unconfirmed`, сохраняет
`delivery_items.delivered=0` и не захватывает пользовательские/модельные/tool claims.
Явная отмена остаётся `cancelled`, без утверждения, что внешний процесс не запускался.

В execution pending context разделён по logical session. Только trusted direct
input использует prepare/finish с user authority. Для reference/delegated/system
есть prepare_with_authority/finish_with_authority(false); подготовленный false
не повышается при завершении или сохранении turn. Сам coordinated work path пока
не подключён к автоматическому recall/capture; безопасность origin не равна его
полной memory интеграции. Ordinary chats сохраняют default-auto consumer.

## Фактический engine

Предыдущая приёмка reader v3 через `status`/`verify` на этой машине показала:

| Проверка | Факт |
|---|---|
| `sqlite_version()` | `3.53.2` (3053002) |
| `sqlite_source_id()` | `2026-06-03 19:12:13 d6e03d8c777cfa2d35e3b60d8ec3e0187f3e9f99d8e2ee9cac695fd6fcdf1a24` |
| FTS5 / JSON1 / FK | доступны; `foreign_keys=ON` на каждом соединении |
| `journal_mode` | `wal` |
| `synchronous` | `FULL` (2) |
| core `secure_delete` | `1` |
| FTS5 `secure-delete` | `1` (persistent FTS config; не CREATE-опция) |
| schema | main и guard `user_version=3`, проверяется до изменяющего DDL |

Версия `rusqlite` сама по себе не является runtime-evidence; эти значения читаются
из живого соединения и проверяются в тестах. Context7 сверены
`/rusqlite/rusqlite/v0.40.2` (tag 0.40.2, bundled SQLite 3.53.2) и
`/websites/sqlite_docs` (unversioned; индексное покрытие unknown). Для FTS5
`secure-delete` использована документированная команда
`INSERT INTO memory_fts(memory_fts, rank) VALUES('secure-delete', 1)`, а не
CREATE-опция; `integrity-check` выполняется с `rank=1` на external-content FTS.

## Схема v4 и совместимость

Текущий main reader использует `user_version=4`, guard сохраняет отдельную
версию3: его формат и смысл не менялись. Main v4 закрывает старому reader доступ
к новым строгим процедурным условиям: прежний v3 renderer выдавал бы их по
лексическому совпадению и обрезал ограничения. Физическая схема main прежняя;
проверенная заполненная v3 повышается атомарной сменой версии без смены IDs,
оснований и отзывов. Неизвестная/future версия отклоняется до записи.

Автоматический опыт одного Python-script recovery хранит весь исходный argv,
явную ошибку и ровно одно изменение option. Перед выдачей необходима полная
baseline-команда текущей работы с теми же interpreter/fixed аргументами,
порядком и числом operands, а также точная строка ошибки. Только явные
относительные пути абстрагируются; произвольные dotted слова остаются условиями.
Нативный исполнитель выбирает действие сам. Квитанция связывает доставленную
ревизию с фактическим успешным tool event; exit0 не устанавливает полезность.
При недостаточном бюджете процедура пропускается целиком. Это проектный
наблюдательный опыт, без заявления причинного закона или новых полномочий.

Один authoritative store:

- `projects` + `project_paths` — стабильная логическая идентичность проекта и
  отдельный alias-индекс путей. Ключ проекта задаёт доверенный хост; basename,
  время и native session id не являются ключом. Перенос пути с тем же ключом
  продолжает проект, одинаковые имена разных путей не смешиваются.
- `memories` — тело, scope (`project`/`global`), kind
  (`fact`/`preference`/`lesson`/`hypothesis`/`decision`), evidence
  (`verified_tool`/`user_asserted`/`model_asserted`/`inferred`), status, revision,
  условия, tags, источник/event uid, `supersedes_id`, `valid_until`.
  ID создаётся независимо от содержимого через `new_id("m")`: tombstone не
  содержит перебираемого digest короткого значения. Индексированный `dedup_text`
  — очищаемая нормализованная часть payload, не постоянная идентичность.
- `memory_bases` → `basis_events` / `basis_memories` — малый ledger: корни одного
  basis требуются вместе, явно зарегистрированные basis являются альтернативами.
  Унаследованные event UID и memory revisions фиксируются при вставке. Два события
  failure→success записываются одним basis; отзыв любого закрывает последовательность.
  `memory_edges` сохраняет совместимую проекцию, одиночный `source_event_uid` —
  совместимое поле; полная eligibility проверяется по ledger.
- `memory_occurrences` — происхождение контролируемых текстовых копий, включая
  автоматические повторы. Повтор не добавляет независимый basis. Поддерживающее
  свидетельство не объявляется копией последующего derived-утверждения: забывание
  утверждения сохраняет его независимых предков. Явное новое свидетельство передаётся
  через trusted `remember_independent`; `remember_derived` указывает реальную опору.
- Bundle fingerprint зависит только от opaque memory IDs/revisions. При forget
  очищаются относящиеся `turns.context_hash` и SHA удаляемых/непроверяемых snapshots;
  отставленные metadata не сохраняют content digest забытого payload.
- `events` — нормализованные входы/ответ/наблюдения с уникальным event uid;
  сырой текст ограничен и имеет TTL.
- `turns` + `delivery_items` — prepared/delivered/completed/cancelled/unknown,
  факт подачи, revision на момент подачи, отдельные `applied`/`evidence`/`useful`.
- `snapshots` — зарегистрированные SQLite-снимки.
- `memory_fts` — external-content FTS5 с триггерами в той же транзакции.
- sidecar `guard.db` — tombstones forget и event cancellations. Он лежит рядом с
  основным store и проверяется после restore; это отдельный свежий реестр отказов,
  а не копия внутри старого snapshot.

Запись memory и полного basis — одна короткая `BEGIN IMMEDIATE` транзакция;
ACK только после commit. Внутрипроцессные writers сериализуются коротким mutex,
межпроцессные — SQLite WAL/busy. Никакой SQL-lock не держится во время вызова
модели/сети. Внутрипроцессный mutex — не отдельный продуктовый daemon и не
замена WAL-проверкам.

## Автоматический путь

`HostSession`/`Memory`:

1. `begin_turn` — bounded recall **до** хода; eligibility (status, scope, project,
   revision, support, tombstones) проверяется в SQL **до** LIMIT и повторно на
   границе подачи. Пустая память не создаёт блок и не оплачивает шаг.
2. `mark_delivered` — только после подтверждённого старта native turn. Без ACK
   `finish` сохраняет неизвестный внешний исход и не записывает опыт/доставку.
3. `complete_turn` — одна транзакция: события, детерминированные пользовательские
   кандидаты, наблюдаемая последовательность tool failure→success, обновление
   turn. Повтор completion идемпотентен; повторная model claim не добавляет
   независимую опору. `unknown` не превращается в success и не повторяет задание.
4. `mark_applied` — отдельный вход для хоста/проверки; возврат RPC или delivered
   не считается пользой.

Пользовательские «запомни / исправь / не используй / забудь» принимаются только
из доверенного user-канала (`user_authority`), не из tool-output, цитаты или
памяти. Для прямого входа `BeginTurn.user_authority=true` применяет «исправь /
не используй / забудь» перед recall; `HostSession::prepare` выставляет флаг сам.
`HostSession::take_controls()` возвращает нейтральные IDs/skips и `forget_reports`.
При прямом CLI-вызове `begin` нужен `--authority`; авторизация только в `complete`
остаётся совместимым post-turn fallback и не исправляет уже прошедшую подачу.
Цель — точный ID либо однозначный полный title/body в разрешённом scope.
Неоднозначная цель даёт нейтральный skip без удаления/новой текстовой копии.
Code fences, blockquotes, tool/model payload не становятся командами. Control turn
и подтверждение не сохраняют target как новый prompt/event/tool lesson.

## Исправление, отзыв, забывание

- `correct(id, expected_revision, ...)` — CAS, старая версия становится
  `superseded`, новая — отдельная активная; зависимые от старой опоры становятся
  `stale`, независимая альтернатива остаётся.
- `retract` — CAS и `retracted`; reader не выдаёт.
- `forget` — tombstone и запрет корней текстовых копий фиксируются в guard
  **до** физического удаления. `forget_event` запрещает конкретный источник.
  Зависимая единица без действительного basis теряет тело/title/search/FTS;
  другая действительная опора и независимые записи сохраняются. Raw events,
  `turns.prompt`, outcome evidence и отслеженные delivery echoes очищаются.
  Повтор/поздний worker не может повторно захватить запрещённые roots.
  `dedup_text` зависимого payload тоже очищается. Свежий разрешённый источник
  может записать тот же текст с новым opaque ID: вечного content blacklist нет.
- После SQL commit удаляются зарегистрированные копии с зависимым payload и
  выполняется `PRAGMA main.wal_checkpoint(TRUNCATE)`. `ForgetReport` отдельно
  показывает busy/WAL и `snapshots_pending`; `engine_physical_commit=true` возможен
  только без этих остатков. Повтор forget завершает ранее неудавшуюся очистку.
  Core secure_delete + FTS secure-delete проверяются NTFS-канарейками.
- Зарегистрированные snapshot, содержащие забытую строку, удаляются; чужие
  backups, уже переданный внешнему CLI контекст и внешние истории не обещаются
  удалёнными.

## Snapshot / restore

`snapshot` санитизирует текущие отказы и коммитит tainted запись до создания
payload. Create-new handle/identity фиксируются перед `VACUUM INTO`; проверенный
файл повышается в registered. Ошибка убирает подтверждённую собственную копию
либо оставляет известный pending path для forget, без fake physical completion.
Guard writer lock упорядочивает создание/регистрацию с конкурентным forget.

`restore` проверяет bounded private DB/WAL copy, сохраняя исходный DB/WAL/SHM,
создаёт приватный staging, объединяет свежий
source/target guard и санитизирует memory, зависимые raw events/turns и FTS.
После checkpoint и проверки `VACUUM INTO` создаёт очищенный файл; raw staging
удаляется **до** публикации target. В текущем NTFS-пути публикация — hard link
в том же каталоге, с отказом при существующем target. Даже исторический
`overwrite=true` не удаляет существующий файл; нужен новый путь. Отсутствие
поддержки hard links даёт ошибку. Guard cutoff фиксируется до публикации;
независимая восстановленная копия не является live-синхронизацией других store.
Входной внешний архив не редактируется. Ошибка очистки staging явно сообщает
остаток и не называется успешным restore.

Known v3 archive мигрирует только в private staging. После guard cutoff restore
накладывает текущие inactive status/revision из сохранённого authoritative main
и исключает реально зависимые записи, сохраняя независимые основания. Public
Memory writers используют `BEGIN IMMEDIATE` с attached guard, поэтому current
correct/retract блокируются до публикации. Новая corrected запись, отсутствующая
в старом архиве, автоматически не импортируется. Один guard без текущего main не
восстанавливает knowledge controls; дальнейшей live-синхронизации копий нет.

## Импорт legacy

Пустые v1/v2 и известная заполненная v3 мигрируют атомарно в main v4.
Заполненные v1/v2 и их snapshots отвергаются
до DDL: v1 потеряла roots/копии, обе формы сохраняли content-derived memory IDs,
которые нельзя честно переписать вместе с неизвестными внешними ссылками.
Заполненный unversioned guard также отвергается без изменения; только пустой
guard с нулевым epoch может быть помечен v3. Нужна отдельная явно назначенная
re-ingestion; реального импортёра нет. Future schema проверяется до DDL main
**и** guard. Синтетические проверки покрывают отказ без изменения файла и
rollback частично начатого schema migration.

`inspect_legacy(path)` открывает чужую базу только read-only, перечисляет
`user_version`/таблицы и отказывается импортировать без явно назначенного
источника. Реального импортёра в этой задаче нет: синтетическая проверка
подтверждает отказ от несовместимой/будущей схемы до записи. Имена старых колонок
`owner/trust/score` не поднимаются в новые права/счётчики.

## Безопасность

- Секреты (`sk-`, `ghp_`, Bearer, `password/token/пароль/...`) маскируются до
  persistence; содержимое private CLI home не сохраняется как память.
- Пользовательский текст не становится SQL: все значения параметризованы,
  FTS-запрос собирается только из alphanumeric-токенов.
- Source event IDs — непрозрачные stable identities доверенного host. Не подставлять
  туда user/tool text либо его digest: source IDs остаются в revocation metadata.
- Блок памяти отдаётся как reference data с явным заголовком; он не расширяет
  права, цель, бюджет и не исполняет свои советы. Память не является системной
  инструкцией.
- Скрытые reasoning/streamed token не пишутся отдельными fsync-транзакциями;
  сохраняются нормализованные логические наблюдения.

## Проверки

`cargo test` (Windows, debug) покрывает: engine/pragmas/future/partial schema;
автоматический capture и следующую подачу; explicit controls; scope/перенос пути/
одинаковые имена; RU/EN/synonym и неприменимый случай; duplicate/replay; поздний
cancel; конкурентные writers; инъецированный сбой составной записи; FTS
rank=1 corruption→repair; forget→FTS/events/turn/snapshot/canary; restore без
оживления; busy limit; Unicode/Windows path; CLI JSON. `tests/memory_lifecycle.rs`
добавляет совместные roots/альтернативы/контролируемые повторы, late/replay,
raw+FTS+byte restore, pre-recall controls, unknown без ACK и честный busy/copy остаток.

`cargo test --release --test cost -- --ignored --nocapture` на объявленном
fixture прежней v1 (700 записей + 30 capture-циклов, Windows, release) дал:
`recall_p50≈1.10 ms`, `recall_p95≈1.78 ms`, `capture_p50≈5.47 ms`,
`capture_p95≈5.85 ms`, `~1.6 KB` основного DB на seed. Это измерение конкретного
fixture v1, не измерение нового ledger v3 и не обещание универсального SLA.

## Известные границы

- Гарантия условна: host указывает все известные необходимые roots и реальные
  независимые основания. Неучтённая внешняя копия/скрытая derivation либо нарушенный
  trusted input не становятся доказанными источниками по текстовому сходству.
  Raw scrub имеет гранулярность отслеженного source/delivery turn. Уже переданный
  внешнему CLI контекст, его история и входные внешние архивы не отзываются.
- После аварии процесса до успешного restore может остаться приватный staging;
  завершённой физической очистки без успешного результата не заявляется.
- Библиотека/CLI — локальный operator seam, не sandbox от программ того же
  OS-пользователя с доступом к файлам или публичному connection() API.
- Поиск лексический: FTS5/prefix + фиксированная небольшая таблица RU/EN
  синонимов. Пары вне таблицы могут не найтись; embeddings/reranker не ставились.
- `global` используется только при `global_allowed`, который задаёт доверенный
  хост; автоматическое повышение частного проекта в global не выполняется.
- `mark_applied` не вызывается автоматически из окна: применение и польза должны
  иметь фактическое свидетельство хоста, а не вывод из `delivered`/RPC.
- Consumer сохраняет проверенный структурный tool outcome. Generic lifecycle
  и reasoning не поднимаются до exit0; недоступные поля не выдумываются.
- Housekeeping ограничен: TTL events, abandoned turns, WAL checkpoint, FTS repair;
  память по одному возрасту не удаляется. Старые зарегистрированные снимки
  удаляются только при forget, а не по возрасту.
- FTS verification использует writable private copy: `integrity-check` — команда
  через INSERT. Исходный snapshot не открывается SQLite даже read-only;
  его main/sidecars сохраняются. Inspection256MiB/10s ограничена и не аттестует
  враждебную same-user подмену или произвольный live filesystem snapshot.
- Импорт реального legacy-источника не реализован без назначенного источника.

## Интеграция

Штатный consumer — `../execution/src/memory.rs`, реализация `MemoryHooks` из
`../execution/src/handoff.rs`. Он включён ordinary chat по умолчанию: trusted user
prepare/recall/control до отправки, подтверждённая native-доставка и capture
после завершения. ACP stdin write доставкой не объявляется. Отдельного сервиса
или ручного remember для обычного пути нет.

Store хоста — `<authority-home>/mem/store.db` и соседний `guard.db`. Standalone
CLI требует explicit --db; работа с live пользовательским домом не входит
в нынешние права приёмки. История разговора и native-истории
управляются отдельно; forget модуля очищает память и её подконтрольные копии.

Прежний consumer patch на отвергнутом inherited UI снят с активного маршрута.
Его точная версия сохранена в локальном Git commit
`09fc1fc6bb011c573dd13d34bba6b318d6762f0e`.

Принятая native-проверка12.11 использовала обычное предпочтение пользователя, автоматически
полученное в Codex-ходе, и новые Codex/Grok/dsh-сессии. Ручного seed нет.
Результаты — `dev/sol/native-proof-20261112/run-2/result.json`, корректный другой
проект — `boundary.json`. Проверено применение конкретного предпочтения;
универсальная семантическая польза или выполнение всего задания этим не доказаны.
