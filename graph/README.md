# fgraph — read-only impact graph for Fractal

`fgraph` отвечает на вопрос «что затронет правка этого файла/символа» по
**фактически прочитанным байтам** выбранного корня: потребители с местом и
основанием, договоры/проверки из явных документов и реестра, транзитивные
пакетные/файловые связи и явное непокрытое. Это самостоятельный Rust
library/CLI; окно, память, model loop, авторизация и UI не меняются.

Модуль — `graph/**` локального dev. Safety-кандидат6f47191 принят и сведён9fdf1c3:
97lockedtests/release и11Root checks; dev/sol/system-audit-20261113/ACCEPTANCE-graph.md.
Предыдущий2e8a816/379b2c6 и его benchmark — датированное основание, не замер новой
private-copy цены. Индекс — производная SQLite-проекция;
исходники проекта и Git не переписываются.

## Сборка и запуск (Windows)

В активном ходе используется один общий Cargo target/писатель из task/STATE,
см. [execution](../execution/README.md#разработка-и-свидетельства). Пример ниже
показывает самостоятельную сборку: не создавать её параллельно полному кэшу
другого worktree. После последнего release/proof consumer target убирается.

```powershell
cargo build --release --locked --manifest-path graph/Cargo.toml `
  --target-dir target
```

Для локальной проверки из корня repo используйте собранный CLI и отдельный временный каталог индекса. Статус поставки main2 указан в [бумаге проекта](../../../main2/repo/paper/ENTRY.md).

```powershell
$root   = (Get-Location).Path
$fgraph = Join-Path $root 'target/release/fgraph.exe'
$data   = Join-Path (Split-Path $root) 'runtime/build/graph-check'

& $fgraph index  --root $root --data $data --json
& $fgraph status --root $root --data $data --json
& $fgraph impact --root $root --data $data `
    --target window/src/model.rs --depth 2 --limit 200 --json
```

`--root` и `--data` обязательны. `--data` обязан быть вне выбранного корня.
`--policy` необязателен; без него единственный разрешённый корень — явно
выбранный `--root`. `--json` — единственный контракт для потребителя; без него
печатается краткий человекочитаемый ответ. `--compact` убирает pretty-print.

Коды выхода: `0` — ответ (включая `empty`, `stale`, `partial`, `no_index` с
fallback); `2` — отказ (`DENIED`, `USAGE`, `AMBIGUOUS_TARGET`, `STALE` при
`--require-fresh`, ошибка/повреждение индекса без fallback).

## Команды

После смены policy, правил извлечения или `.gitignore` прежняя проекция не выдаётся
как stale-набор связей: `POLICY_MISMATCH`/`SCOPE_CHANGED` возвращают `no_index`,
без прежних путей/символов/snapshot, и только разрешённый текущий text fallback.
Невозможность проверить текущую область также не разрешает старые данные.
`--require-fresh` отказывает и при отсутствии индекса. Изменение только обычных
source bytes по-прежнему допускает явно помеченный STALE-ответ.

Windows-путь чтения проверяет открытый handle до чтения содержимого, отказывает
reparse/hardlink и пути вне разрешённого root. На время обхода directory handles
не разрешают замену/переназначение каталога; обычное редактирование дочерних файлов
сохраняется. Чтение source/policy ограничено через тот же handle, не после полной
загрузки файла. Закрытые namespaces и размещение index внутри source/Git отвергаются
в CLI и высокоуровневом library-входе. На других ОС защита от конкурентной подмены
путей не аттестована; этот поставляемый срез проверен на Windows.

| Команда | Назначение |
|---|---|
| `index` | Перечитать объявленную область, разобрать изменяемые входы, проверить байты вторым проходом и опубликовать снимок. |
| `status` | Показать принятый снимок, `FRESH/STALE`, изменённые пути, покрытие. |
| `impact` | Потребители/договоры/проверки/unknown/транзитивные связи для `--target`. |

`--target` — путь от корня (`window/src/model.rs`), квалифицированный символ
(`fractal_window_prototype::model::AppState`), публичный re-export
(`fractal_mem::HostSession` → определение `fractal_mem::host::HostSession`),
`путь::Символ` или имя пакета. Неоднозначное имя возвращает `AMBIGUOUS_TARGET`
со списком кандидатов, а не угадывается.

Лимиты: `--depth 1..=8` (по умолчанию 2), `--limit 1..=2000` (200),
`--max-unknowns 1..=500` (100). Порядок детерминирован (depth, путь, строка,
вид, цель); `truncated_edges`/`truncated_unknowns` и totals указаны в конверте.

## Версионированный JSON-конверт

Один и тот же конверт для успеха, пустого ответа, stale, partial, no-index
fallback и отказа:

```json
{
  "schema": "fgraph.envelope.v1",
  "version": 1,
  "command": "impact|status|index",
  "status": "ok|empty|partial|stale|no_index|error|aborted",
  "ok": true,
  "root": "C:\\...",
  "data": "C:\\...",
  "snapshot": { "schema": "fgraph.snapshot.v1", "status": "FRESH|STALE", "...": "..." },
  "coverage": { "declared_scope": "...", "files_scanned": 0, "partial_files": [], "unsupported": [], "generated": [], "denied": 0, "skipped_symlinks": 0, "skipped_ignored": 0, "oversize": 0, "unreadable": 0, "external_macros": [], "notes": [], "semantic_completeness": false },
  "target": { "kind": "file|symbol|package|ambiguous|not_found", "path": "...", "symbol": "...", "package": "...", "cfg": null, "ambiguous": [] },
  "consumers": [ { "kind": "use|reexport|call|macro|mod|include|path_attr|pkg|doc_link|doc_mention|registry|slint_binding", "from": {"path": "...", "line": 1}, "to": {"path": "...", "line": 1, "symbol": "...", "package": "..."}, "status": "resolved|conditional|unknown|partial", "basis": "...", "condition": null, "depth": 1, "transitive": false, "via": [], "public": false } ],
  "transitive": [],
  "contracts": [ { "id": "D12", "source": {"path": "DEPENDENCIES.md", "line": 20}, "surfaces": "...", "owner_trigger": "...", "check": "...", "status": "resolved|conditional", "basis": "...", "condition": null } ],
  "checks": [ { "command": "cargo test ...", "source": {"path": "...", "line": 1}, "status": "suggested", "why": "...", "condition": "fgraph did not run this check", "not_run": true } ],
  "unknowns": [ { "kind": "unresolved_call|unresolved_import|external_macro|generated|partial_parse|unsupported_language|doc_link|fallback_truncated", "path": "...", "line": 1, "name": "...", "reason": "...", "status": "unknown|partial|not_edge" } ],
  "limits": { "depth": 2, "max_edges": 200, "max_unknowns": 100, "edges_total": 0, "unknowns_total": 0, "truncated_edges": false, "truncated_unknowns": false },
  "fallback": { "kind": "text_scan", "trustworthy": false, "pattern": "...", "hits": [], "total_hits": 0, "truncated": false, "basis": "textual word search ... not a resolved dependency" },
  "error": { "code": "NO_INDEX|DENIED|STALE|SCHEMA_MISMATCH|INDEX_CORRUPT|SNAPSHOT_CHANGED|...", "message": "...", "retryable": false },
  "notes": []
}
```

Смысл статусов:

- **`resolved`** — правило разрешило связь в этом снимке (путь/модуль/символ/
  пакет), с основанием и местом.
- **`conditional`** — связь зависит от `cfg`, glob/макроса, generated-соглашения
  Slint или иного условия; условие указано. Это не «связи нет» и не
  компиляционная истина.
- **`unknown`** — конструкция/язык/макрос/ссылка вне правил; показана явно.
- **`partial`** — файл разобран с ERROR-узлами; извлечённые рёбра неполны.

`code`, `docs`, `registry` и память не смешиваются: `doc_link`/`doc_mention`
означают «документ ссылается», `registry` — «строка реестра связывает», а не
«договор соблюдён» или «проверка пройдена». Одинаковый stem (`fc-hire/.../host`) и более длинная историческая копия
того же относительного пути не становятся связью. Точное
`billing/src/lib.rs` или путь, который разрешается от документа, — да. `checks` всегда
`suggested` и `not_run: true`. Их источник — README пакета и документ, который
называет цель; исторический RESULT под каталогом пакета сам по себе проверкой
не становится.

## Актуальность (FRESH/STALE)

Снимок адресуется не HEAD/mtime/Git-blob, а фактическими байтами:

- SHA-256 каждого реально прочитанного выбранного файла (raw bytes, включая
  CRLF, Unicode, BOM);
- digest `.gitignore` и иных scope-входов;
- `policy` (разрешённые корни + deny), `extractor` и `index_schema`.

`FRESH` означает совпадение **объявленной области снимка** и текущих байтов,
политики и версии правил. Это не semantic completeness. `STALE` показывает
`changed_paths` (`added`/`removed`/`modified`) и причины. `NO_INDEX`/`SCHEMA_MISMATCH`
дают fallback; повреждённая БД — `partial` с ошибкой. `--require-fresh` на
stale отказывает с `STALE`.

Изменение при скане: первый проход хэширует именно те байты, которые
разбираются; второй проход перечитывает область, в том числе когда digest
первого прохода совпал с уже принятым снимком. Расхождение отменяет
публикацию (`SNAPSHOT_CHANGED`) и не называется `FRESH`; принятый снимок
остаётся. Сборка идёт в SQLite
транзакции; незавершённая/прерванная сборка не становится accepted. Поздний
writer отсекается монотонным `build_gen`, выделяемым **до** чтения; снимок с
меньшим `build_gen` получает `SUPERSEDED` и не затирает принятый.
Подтверждённый same-content/warm reuse также продвигает build watermark,
сохраняя content generation. Публикация не уменьшает счётчик уже выделенных
build generations; повреждённый/исчерпанный счётчик не сбрасывается в1.

## Что извлекается

- Rust (tree-sitter-rust): определения/`use`/alias/`pub use` re-export/вызовы/
  методы/`mod`/`#[path]`/`include!`/макросы/`cfg`/ERROR-узлы.
- Cargo manifests: пакеты, `[lib]`/`[[bin]]`, path-зависимости, workspace members.
  Cargo metadata/build scripts/сеть не запускаются; lockfile не создаётся.
- Markdown: относительные ссылки, inline-пути/символы, команды в code fences,
  строки таблицы реестра зависимостей (источник — сам `DEPENDENCIES.md`).
- Slint: `property`/`callback`/`public function` ↔ generated
  `get_/set_/on_/invoke_` по соглашению имён. Ребро всегда `conditional`.
  Один вызов, который совпал и с локальным методом (`host.set_context` при
  `HostSession::set_context`), не становится binding; receiver, на котором
  собрано несколько generated-имён (`ui.set_*` / `ui.on_*`), остаётся
  условной связью. Полная компиляционная семантика не обещается.
- Пакеты: path-зависимости из manifest; транзитивные пакетные потребители
  строятся по ним, а не по эвристике имени.

Не поддержано намеренно: SCIP/LSP/LLM-extraction, graph/vector DB, daemon,
watcher, MCP/HTTP, Node/Python runtime, новый compiler host, полное раскрытие
макросов/трейтов/dynamic dispatch/generated кода.

## Library API (Rust)

Crate `fgraph` (edition 2024) exposes the same path as the CLI:

- `build::build(root, policy, data_dir, abort_before_publish)` — scan, parse,
  verify and publish; `BuildError::{Scan, Store, Changed, Aborted}`.
- `index::{allocate_build_gen, publish, open_latest, snapshot_view}` — the
  monotonic generation and read-only latest snapshot.
- `scan::{scan, compare_scans, scope_digest, canonicalize_nearest}` — raw-byte
  scope and the symlink/reparse-safe walk.
- `resolve::Project::{new, find_target, impact_edges, doc_edges_for,
  contracts_for, unresolved}` — cross-file resolution over one snapshot.
- `fallback::text_scan` — explicit untrusted textual fallback.
- `model::Envelope` — the versioned JSON value; `serde_json` serializes it.

Library callers must pass an explicit root and an index data directory outside
that root, and must check `Policy::from_file`/`for_root` before `scan`.

## SQLite projection schema

`{data}/index.db` (WAL):

```sql
meta(key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL) -- schema, next_build_gen
snapshots(gen INTEGER PRIMARY KEY NOT NULL, build_gen INTEGER NOT NULL UNIQUE,
          snapshot_key TEXT NOT NULL, root_key TEXT NOT NULL, created_at_ms INTEGER NOT NULL,
          manifest_json TEXT NOT NULL, data_json TEXT NOT NULL)
```

Only the accepted generation is retained; `VACUUM` is best effort after publish.
`data_json` contains facts/paths/names/statuses and bounded raw excerpts,
document commands and registry cells, not whole source files. This is not a
content-secret detector. The database is disposable; deleting it returns
`NO_INDEX` + textual fallback.

Existing foreign/future/corrupt schema is rejected before SQLite opens the
original for either query or writing. Preflight inspects an owned temporary
DB+WAL copy: READ_ONLY alone can create original WAL/SHM, and a live source is
not declared immutable. Identity, size, modification time and SHA-256 of the
whole pair are checked before/after copying and again before original admission.
Column types, PK/NOT NULL and the required nonpartial unique build constraint
are checked before init DDL. Negative, zero, saturated or inconsistent accepted
generations are rejected before writer admission; an exhausted allocator does
not reset or reissue an ID, while the last supported publication remains readable.
The pair is limited to256MiB with a10s budget checked at IO boundaries; unsafe,
changed, oversized or rollback-journal sources fail closed. This is not a live
SQLite snapshot or hostile-process attestation. Graph writers keep their SQLite
transaction boundaries. Temporary copies close in the call; cleanup failure
reports the owned residual path rather than claiming successful cleanup.

`open_ro` returns a frozen private in-memory view under `query_only`, with the
same public Connection type. SQLite opens only the owned copy, so reading a valid
original also does not create/use its WAL/SHM. The scratch directory closes before
return; the Connection owns the view's lifetime and a256MiB main-page budget.
This adds bounded RAM/copy cost, not a persistent reader cache. Reopen for a newer
view; project byte freshness is still checked separately. Disabling query_only
as a trusted library operator can change private main, not the source index.

## Отказы и их коды

`DENIED` (root outside policy), `DATA_INSIDE_ROOT`, `ROOT_UNAVAILABLE`,
`ROOT_MISMATCH` (индекс в `--data` принадлежит другому root и не читается в
ответ), `SCHEMA_MISMATCH`, `INDEX_CORRUPT`, `NO_INDEX`, `STALE` (only with
`--require-fresh`), `SNAPSHOT_CHANGED`/`BUILD_ABORTED`, `SUPERSEDED`,
`AMBIGUOUS_TARGET`, `TARGET_NOT_FOUND`, `FALLBACK_FAILED`, `USAGE`, `SCAN_FAILED`.
Отказ всегда несёт `schema/version/error`; `NO_INDEX`, `ROOT_MISMATCH` и
`STALE` по умолчанию дают полезный, явно помеченный ответ, а не пустоту.
`ROOT_MISMATCH` не включает пути и символы чужого снимка; fallback, если он
есть, ограничен выбранным root. `edges_total` считает consumers и transitive
до усечения, включая doc/slint рёбра; `truncated_edges` истинен, если хоть
одно из них не попало в ответ.



## Права и границы

- Сначала проверяются явный `--root`/`--policy`; затем enumeration/parse.
  `allowed_roots` политики не расширяются данными проекта.
- Встроенный deny (не отключается политикой): `.git`, `.codex`, `.codex-arch`,
  `private`, `auth`, `secrets`, `media`, `archives`, `*‑data`/`*‑runtime` homes,
  `target`, `node_modules`, `__pycache__`, `.venv`, env/key/DB-файлы и т.п.
- Symlink/junction/reparse внутри корня не обходятся (Windows reparse attribute
  проверяется); файлы/каталоги только read-only.
- Никаких `git add`/`write-tree`/`hash-object -w`, изменения index/refs/object
  store, hooks/filters, запуска исходников проекта или Cargo build scripts.
- `--data` вне корня; индекс не пишет в проект, память, guard или live homes.
  В индексе нет полных исходных файлов: остаются пути, строки, имена, ограниченные
  excerpts/команды/ячейки реестра, основания и статусы. Удаление `data/index.db`
  возвращает `NO_INDEX` + fallback.

## Зависимости

Пины (Cargo.lock в `graph/`): `tree-sitter =0.27.2`, `tree-sitter-rust =0.24.2`,
`rusqlite 0.40.2` (`bundled`, принятая основа), `serde 1.0.229`,
`serde_json 1.0.154`, `sha2 0.10.9`; `tempfile =3.27.0` для ограниченного
preflight staging и tests (существующий lock pin). Лицензии:
tree-sitter/tree-sitter-rust MIT; rusqlite MIT; serde/serde_json/sha2/tempfile
MIT/Apache-2.0. Context7: `/websites/rs_tree-sitter` (unversioned index,
`Parser::set_language`/`parse`/`Node::has_error`), `/websites/rs_tree-sitter-rust`
(`LANGUAGE`); версии сверены с crates.io.

## Происхождение и notices

- Research: `dev/sol/fractal-recon-20261112/graph/REPORT-graph-MVP-20261112.md`
  и `evidence/` (fixture/tsidx), решения
  `dev/sol/DECISIONS-recon-20261112.md`.
- Old fc-graph:
  `dev/dsh08/archive/corpus/CURRENT/fractal-recovery/src/fractalcode/crates/fc-graph`
  — переиспользованы идеи/небольшие приёмы scan/use-tree/resolve/store
  (raw-byte hash, skip symlink/target, leaf `use`, edge basis). Daemon/HTTP/MCP/
  HEAD-refresh и 18-модульная схема не переносились. См. `NOTICE.md`.
- Fixture `graph/tests/fixtures/projA` происходит из recon fixture, расширен
  alias/re-export/foreign/cfg/generated/Slint/registry/deny cases.

## Проверки

```powershell
cargo test --locked --manifest-path graph/Cargo.toml `
  --target-dir target
cargo build --release --locked --manifest-path graph/Cargo.toml `
  --target-dir target
```

Unit-тесты покрывают extractors, policy/glob/deny, scan/gitignore, store
generation/late-writer, fallback boundaries. Integration `graph/tests/impact.rs`
— alias/re-export/foreign/cfg/generated/partial/no-index/stale/two-worktree/
Unicode-CRLF-case/reparse/abort/schema/corrupt/limits/CLI. Точные прогоны и
замеры — в `C:\Users\admin\fractal\dev\dsh\RESULT-graph-impact-20261112.md` и
`...\graph-runtime\graph-impact-20261112\evidence\`.

## Измеренный первый срез (эта машина, не SLA)

Windows, release executable, `--policy` исключает `graph/tests/fixtures/**`,
`graph/target/**`, `graph/README.md`, `graph/NOTICE.md`; selected files = 99.

| Операция | Время | Результат |
|---|---:|---|
| холодный `index` (fresh data dir) | 465 мс | generation 1, DB 1 884 160 B |
| тёплый `index` (те же байты) | 187 мс | same content, generation без изменений |
| `status` | 186 мс | FRESH |
| `impact window/src/model.rs` | 224 мс | 67 consumers, D13/D15, 2 checks, 9 unknowns |
| `impact mem/src/host.rs` | 201 мс | 14 consumers, D12, 4 checks, 23 grouped unknowns |
| `impact window/ui/app.slint` | 299 мс | 72 conditional Slint bindings, D15, 2 checks |

Fixture benchmark (не product): cold index 230 мс, warm 193 мс, stale status
201 мс, reindex после правки 202 мс, impact 205 мс, DB 57 344 B;
`rg -nw charge` по той же фикстуре — 26 мс. Для уникального идентификатора в
маленьком репозитории простой `rg` достаточен; граф добавляет alias/re-export/
cfg/generated/договор/проверку/unknown, а не скорость. Полная цена включает
scan, hash, parse и process startup; цифры не переносятся на другой носитель.

Consumer/check: запрос `impact mem/src/host.rs` дал checks из `mem/README.md`;
по этому основанию выполнен `cargo test --locked --manifest-path mem/Cargo.toml`
— все suites прошли (`evidence/check-mem.txt`). Это проверка, а не доказательство
семантической полноты графа.


## Ограничения

- Синтаксический слой не является компилятором: traits/dynamic dispatch,
  раскрытие макросов, proc-macro, generated/OUT_DIR, не-Rust языки и часть
  неоднозначных имён остаются `unknown`/`conditional`/`partial`.
- Slint-связь — соглашение имён, не проверенная кодогенерация.
- Fallback — текстовый поиск, не dependency; его hits помечены `trustworthy:false`.
- `FRESH` не обещает semantic completeness; `empty` при наличии unknown не
  означает «связей нет».

## Принятие и зависимости

Прежняя редакция `190c8b5:DEPENDENCIES.md` содержала заголовки D01–D34. Типизированные контракты извлекаются из строк таблицы; в том файле таких строк нет. Примеры поддержанного формата находятся в тестах `src/extract/markdown.rs`. Действующие условия включения графа определяет [архитектурный план](../../../main2/repo/paper/02-development/ARCH-PLAN.md). Приёмка, точные
проверки, источники и поставленный executable —
`dev/sol/ACCEPTANCE-graph-20261112.md` и GRAPH-build-20261112.json.
Они относятся к своему проверенному составу; отдельная CLI-поставка не означает
встроенный граф в окне или полную смысловую зависимость каждого языка.
