# Fractal · Moon Silver Windows prototype

Живое Windows-окно для работы с установленными Codex CLI, Grok Build и
официальным dsh CLI. Один процесс окна держит один активный CLI; история,
черновик, выбранные параметры и native-связка сохраняются между запусками.

## Замороженная визуальная основа

Вёрстка, палитра, композиция, размеры, маскот и лента не перерабатывались.
Основа взята из переданного events-исходника:

- `ui/app.slint` — `...backup-20261106/fractal-chat-events-preview-20261106.tar.gz.contents/slint-static/ui/app.slint`
- `ui/ink.slint`, `ui/event-feed.slint`, `ui/event-samples.slint` — оттуда же
- `ui/mascot-frames.slint` — из approved Moon Silver `sources-0eb1a6f`

В эти файлы добавлены только данные, bindings, callbacks и логика существующих
контролов. Проверка Sol:

```powershell
python C:\Users\admin\fractal\dev\sol\check-window-design-20261112.py --root C:\Users\admin\fractal\dev\dsh\work\windows-prototype-20261112
```

Guard проверяет замороженные визуальные объявления и состав элементов; он
дополняет, но не заменяет UI-прогон.

## Сборка и запуск

```powershell
cd C:\Users\admin\fractal\dev\dsh\work\windows-prototype-20261112\window
cargo build --release --locked
```

Готовый запуск сдаётся вне worktree, в
`C:\Users\admin\fractal\dev\window-prototype\windows-prototype-r4\`.
Состояние по умолчанию — подкаталог `state` рядом с executable; путь можно
переопределить переменной `FRACTAL_WINDOW_HOME`. Все runtime-данные, логи,
изолированные тестовые проекты и handoff-файлы находятся только там.

## Управление

- Три вкладки сверху: **Codex**, **Grok**, **dsh**. Переключение CLI закрывает
  прежний процесс и открывает последнюю локальную сессию этого CLI; native ID не
  переносится между CLI.
- `+` сверху или слева от композера — новая локальная сессия текущего CLI.
- `Enter` — отправить. `Shift+Enter` — новая строка; многострочный черновик
  сохраняется. Пока идёт ход, `Enter` добавляет строку в следующий черновик.
- Кнопка `↑` во время хода становится `■` и адресно останавливает текущую
  попытку. Неизвестный результат показывается как «остановка не подтверждена».
- `Модель` / `Усилие` внизу циклически перебирают **весь** каталог текущего
  подключения. Точный выбор — команды `/model <id|номер>` и
  `/effort <id|номер>`.
- `/project <абсолютный путь>` — открыть рабочий каталог.
- `/session <номер|id>` — выбрать сессию проекта; `/sessions` — показать их в
  `03 Границы`; `/new` — новая сессия.
- `/help` — справка. `Ctrl+L` — фокус в композер, `Ctrl+I` — тема,
  `Ctrl+M` — движение.
- `03 Границы` показывает реальные модели/усилия, native-состояние, контекст,
  сессии проекта и запросы разрешений.

## Подключения

| CLI | Проверенный запуск | Каталог | Возможности, которые использует окно |
|---|---|---|---|
| Codex 0.167.1 | native `codex.exe app-server --listen stdio://` | `model/list` с `includeHidden:true` и пагинацией; `supportedReasoningEfforts` | `thread/start|resume`, `turn/start|interrupt`, дельты сообщений, tool lifecycle, approvals, token usage |
| Grok Build 1.0.77 | `grok.exe agent --no-leader stdio` | ACP `session/new`/updates `configOptions`; `_x.ai/models/update` | `session/resume`, `session/prompt/cancel`, `set_config_option`, permission requests, generic tool updates |
| dsh 0.2.2-rc.1 | `dsh.cmd --profile acp`, `DSH_HOME=C:\dsdev` | ACP `configOptions` с opaque provider/model и `reasoning_effort` | `session/new/list/resume/close`, `session/prompt/cancel`, `request_permission`, committed messages/tool lifecycle/usage; без raw deltas |

Авторизацию и model/tool loop ведут сами CLI. Окно не читает и не копирует
секреты и не создаёт собственный цикл модели. `~/.codex` и `.codex-arch`
напрямую не читаются и не изменяются; Codex запускается со своей штатной
авторизацией.

## Состояние и handoff

`<runtime>/state/state.json` — проекты, локальные сессии, черновики, выбранные
модель/усилие, native ID. Запись атомарная. `<runtime>/logs/*.log` — stderr
дочерних CLI и не-JSON строки.

`<runtime>/handoff/events.jsonl` и `turns.jsonl` — **не память**, а нормализованный
append-only handoff для memory-master:

- `before_send` — точка после принятия ввода, до записи prompt в CLI; может
  вернуть контекстный префикс (`None` по умолчанию).
- `after_turn` — терминальный outcome с native/local turn ID, статусом,
  ассистентским текстом, tool-call'ами, usage и длительностью.
- `connection` — фактические capability-декларации, полученные от CLI, и
  адаптерные возможности.
- `turn_started`, `tool`, `progress`, `permission_request`, `permission_resolved`,
  `assistant_message`, `turn_outcome`, `error`.

Схема: `fractal.window.handoff.v1` (`src/handoff.rs`). Memory engine отсутствует;
окно работает без него и не имитирует recall. Точка consumer-патча — этот commit
и `src/handoff.rs` в нём.

## Проверки

```powershell
cargo test --locked
cargo build --release --locked
.\target\debug\fractal-window-prototype.exe --ui-self-test --no-maximize --still
```

Короткий реальный прогон каждого CLI (создаёт отдельный home):

```powershell
$env:FRACTAL_WINDOW_HOME="C:\...\state-codex"
.\target\debug\fractal-window-prototype.exe --smoke codex `
  --prompt "Reply with exactly CODEX_PROBE_OK. Do not use any tools." `
  --followup "Reply with exactly CODEX_FOLLOW_OK. Do not use any tools." `
  --no-maximize
```

Аналогично `--smoke grok` и `--smoke dsh`. Для безопасного permission-прогона
используется явный только-тестовый флаг `--auto-permission-first`; в обычном окне
скрытого auto-approve нет.

## Ограничения прототипа

- Замороженная вёрстка не имеет выпадающих меню проекта/модели. Выбор сделан
  через существующие вкладки/кнопки и команды; все каталоги доступны, но без
  нового layout.
- Карточка разрешения имеет две существующие кнопки: «разрешить один раз» и
  «отклонить». Codex-варианты `acceptForSession`/`cancel` не выводятся отдельно;
  основные один-раз-разрешить/отклонить отправляются реально.
- dsh ACP не отдаёт raw provider deltas; окно показывает committed chunks.
  Usage приходит не на каждом ходе.
- Один активный CLI на окно. Параллельные подключения, рейки host, память,
  codebox, orchestration и полировка не входят в этот прототип.

## Происхождение

- UI: переданный events-исходник 2026-11-06 и approved Moon Silver pack.
  `event-samples.slint`/`ink.slint`/`mascot-frames.slint` сохранены без правок
  вёрстки; `app.slint`/`event-feed.slint` получили только bindings.
- Backend: собственный адаптер этого прототипа, выверенный по установленным
  CLI и их runtime handshake/схемам 12.11.2026. Сторонние шрифты — Inter и
  JetBrains Mono, SIL OFL 1.1 (`assets/*.OFL.txt`). Slint 1.18.1 — см.
  https://slint.dev/license/.
