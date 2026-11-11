# Fractal/mem — автоматическая память на Rust/SQLite

Этот каталог — самостоятельный модуль Fractal/mem: библиотечное ядро `fractal_mem` и
исполняемый вход `fractal-mem`. Он не является портом семи старых крейтов и не
восстанавливает старую грамматику атома. Модуль реализует проверяемую основу:
автоматический capture → recall → bounded delivery → observed outcome → correction /
retraction / forget, с проектным scope по умолчанию.

## Границы и запуск

- Rust edition 2024, MSRV 1.92.
- `rusqlite 0.40.2` с `bundled` (фактический `libsqlite3-sys 0.38.2`, SQLite 3.53.2).
- `serde 1.0.229`, `serde_json 1.0.154`, `sha2 0.10.9`; dev: `tempfile 3.27.0`.
- Продуктовая запись — только в явно выбранный новый дом. По умолчанию CLI берёт
  `%LOCALAPPDATA%\Fractal\mem\store.db`; для проверок используйте `--db` и дом
  `C:\Users\admin\fractal\dev\mem-runtime`. Старые `~/.fractalmem` и реальные
  старые базы не открываются и не импортируются автоматически.
- Отдельного daemon, шины, графа, embeddings/reranker и Python в продуктовой
  логике нет.

```powershell
cargo build --release --locked
.\target\release\fractal-mem.exe init --db C:\...\mem-runtime\store.db --json
.\target\release\fractal-mem.exe remember --db ... --project C:\work\p --text "..." --json
.\target\release\fractal-mem.exe recall --db ... --project C:\work\p --query "..." --json
```

Библиотечный вход для хоста — `HostSession` (см. `src/host.rs`): `prepare(prompt)`,
`started()` только после реального старта native turn, `assistant`/`tool` по
фактическим событиям, `finish(outcome)` после завершения. `started` не вызывается
до prepare/spawn; ошибка/unknown не выдаются за полезный исход.

## Фактический engine

`status`/`verify` на этой машине показывают:

| Проверка | Факт |
|---|---|
| `sqlite_version()` | `3.53.2` (3053002) |
| `sqlite_source_id()` | `2026-06-03 19:12:13 d6e03d8c777cfa2d35e3b60d8ec3e0187f3e9f99d8e2ee9cac695fd6fcdf1a24` |
| FTS5 / JSON1 / FK | доступны; `foreign_keys=ON` на каждом соединении |
| `journal_mode` | `wal` |
| `synchronous` | `FULL` (2) |
| core `secure_delete` | `1` |
| FTS5 `secure-delete` | `1` (persistent FTS config; не CREATE-опция) |
| schema | `user_version=1`, проверяется до изменяющего DDL |

Версия `rusqlite` сама по себе не является runtime-evidence; эти значения читаются
из живого соединения и проверяются в тестах. Context7 сверены
`/rusqlite/rusqlite/v0.40.2` (tag 0.40.2, bundled SQLite 3.53.2) и
`/websites/sqlite_docs` (unversioned; индексное покрытие unknown). Для FTS5
`secure-delete` использована документированная команда
`INSERT INTO memory_fts(memory_fts, rank) VALUES('secure-delete', 1)`, а не
CREATE-опция; `integrity-check` выполняется с `rank=1` на external-content FTS.

## Схема v1

Один authoritative store:

- `projects` + `project_paths` — стабильная логическая идентичность проекта и
  отдельный alias-индекс путей. Ключ проекта задаёт доверенный хост; basename,
  время и native session id не являются ключом. Перенос пути с тем же ключом
  продолжает проект, одинаковые имена разных путей не смешиваются.
- `memories` — тело, scope (`project`/`global`), kind
  (`fact`/`preference`/`lesson`/`hypothesis`/`decision`), evidence
  (`verified_tool`/`user_asserted`/`model_asserted`/`inferred`), status, revision,
  условия, tags, источник/event uid, `supersedes_id`, `valid_until`.
- `memory_edges` — `derived_from`/`supports`/`mention`; invalidation идёт по
  `derived_from` с зафиксированной revision опоры, а не по текстовому сходству.
- `events` — нормализованные входы/ответ/наблюдения с уникальным event uid;
  сырой текст ограничен и имеет TTL.
- `turns` + `delivery_items` — prepared/delivered/completed/cancelled/unknown,
  факт подачи, revision на момент подачи, отдельные `applied`/`evidence`/`useful`.
- `snapshots` — зарегистрированные SQLite-снимки.
- `memory_fts` — external-content FTS5 с триггерами в той же транзакции.
- sidecar `guard.db` — tombstones forget и event cancellations. Он лежит рядом с
  основным store и проверяется после restore; это отдельный свежий реестр отказов,
  а не копия внутри старого snapshot.

Запись одной логической операции — одна короткая `BEGIN IMMEDIATE` транзакция;
ACK только после commit. Внутрипроцессные writers сериализуются коротким mutex,
межпроцессные — SQLite WAL/busy. Никакой SQL-lock не держится во время вызова
модели/сети. Внутрипроцессный mutex — не отдельный продуктовый daemon и не
замена WAL-проверкам.

## Автоматический путь

`HostSession`/`Memory`:

1. `begin_turn` — bounded recall **до** хода; eligibility (status, scope, project,
   revision, support, tombstones) проверяется в SQL **до** LIMIT и повторно на
   границе подачи. Пустая память не создаёт блок и не оплачивает шаг.
2. `mark_delivered` — только после фактического старта native turn. Если turn не
   стартовал, `finish` отменяет его и не записывает опыт.
3. `complete_turn` — одна транзакция: события, детерминированные пользовательские
   кандидаты, наблюдаемая последовательность tool failure→success, обновление
   turn. Повтор completion идемпотентен; повторная model claim не добавляет
   независимую опору. `unknown` не превращается в success и не повторяет задание.
4. `mark_applied` — отдельный вход для хоста/проверки; возврат RPC или delivered
   не считается пользой.

Пользовательские «запомни / исправь / не используй / забудь» принимаются только
из доверенного user-канала (`user_authority`), не из tool-output, цитаты или
памяти. «Забудь» с неоднозначной целью не делает blanket delete; «не используй»
с неоднозначной целью сохраняет предпочтение, а не удаляет похожие записи.

## Исправление, отзыв, забывание

- `correct(id, expected_revision, ...)` — CAS, старая версия становится
  `superseded`, новая — отдельная активная; зависимые от старой опоры становятся
  `stale`, независимая альтернатива остаётся.
- `retract` — CAS и `retracted`; reader не выдаёт.
- `forget` — guard-tombstone фиксируется **до** физического удаления. Затем в
  одной транзакции: stale зависимых, удаление памяти/FTS/delivery, scrub
  source-событий и `turns.prompt` этого хода. После commit — `wal_checkpoint(TRUNCATE)`
  и удаление зарегистрированных снимков, которые действительно содержат эту строку;
  несвязанные снимки сохраняются. Busy/остаток WAL указывается как остаток, а не
  физическое завершение. Core secure_delete + FTS secure-delete проверяются
  NTFS-канарейкой в тестах.
- Зарегистрированные snapshot, содержащие забытую строку, удаляются; чужие
  backups, уже переданный внешнему CLI контекст и внешние истории не обещаются
  удалёнными.

## Snapshot / restore

`snapshot` делает `VACUUM INTO` (не копирует db/wal/shm по отдельности), проверяет
integrity/FK/FTS и регистрирует файл. `restore` пишет только в **другой** файл,
отказывается молча перезаписывать живой store, переносит текущий guard и
переигрывает tombstones/event cancellations поверх старой копии. Внешняя старая
копия не оживляет забытое.

## Импорт legacy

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
оживления; busy limit; Unicode/Windows path; CLI JSON.

`cargo test --release --test cost -- --ignored --nocapture` на объявленном
fixture (700 записей + 30 capture-циклов, Windows, release) дал:
`recall_p50≈1.10 ms`, `recall_p95≈1.78 ms`, `capture_p50≈5.47 ms`,
`capture_p95≈5.85 ms`, `~1.6 KB` основного DB на seed. Это измерение конкретного
fixture, не обещание универсального SLA.

## Известные границы

- Поиск лексический: FTS5/prefix + фиксированная небольшая таблица RU/EN
  синонимов. Пары вне таблицы могут не найтись; embeddings/reranker не ставились.
- `global` используется только при `global_allowed`, который задаёт доверенный
  хост; автоматическое повышение частного проекта в global не выполняется.
- `mark_applied` не вызывается автоматически из окна: применение и польза должны
  иметь фактическое свидетельство хоста, а не вывод из `delivered`/RPC.
- В integration-патче окна tool-события мапятся только по явным статусам,
  доступным окну; exit code не выдумывается.
- Housekeeping ограничен: TTL events, abandoned turns, WAL checkpoint, FTS repair;
  память по одному возрасту не удаляется. Старые зарегистрированные снимки
  удаляются только при forget, а не по возрасту.
- Snapshot-проверка FTS открывает файл writable, потому что FTS5
  `integrity-check` — команда через INSERT; логические строки не меняются.
- Импорт реального legacy-источника не реализован без назначенного источника.

## Интеграция

Тонкий патч окна и инструкция — `integration/window-20261112/`. Он подготовлен по
переданному snapshot окна `sha256 57c16c...`; точный финальный snapshot окна
подтверждается launch/handoff-записью Sol. Патч проверен на отдельной
materialization: `patch -p1` + `cargo build`/`cargo check --locked` проходят.
Три реальных native smoke-прогона (Codex 0.167.1, Grok 1.0.77, dsh ACP profile)
через этот патч получили seeded память и ответили `BANANA42`; в их private
`mem/store.db` turn completed, `delivery_items.delivered=1`, `applied=0`.
Это факт доставки/входа, не доказательство причинной пользы; полезность
проверяется отдельным реальным tool-сценарием в `tests/benefit.rs`. Финальная
native-приёмка остаётся за освобождённым snapshot окна и Sol; mock/manual seed её
не заменяет.
