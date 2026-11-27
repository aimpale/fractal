# Fractal — окно общего исполнения

Окно Slint — клиент [общего execution host](../execution/README.md), того же,
которым пользуется fractal.exe. В этом срезе обычный живой чат — Codex.
dsh и grok как live-chat отказывают до процесса
(`execution/src/backend.rs`, `native_route_unavailable`). Их собственные CLI,
инструменты и авторизация этим не отменяются. Окно показывает факты и отправляет
адресованные команды; state/control/native stdin принадлежат host.

Линию исходника и условия приёмки определяет [вход в разработку](../../../main2/repo/paper/ENTRY.md). Какую сборку открывает `Fractal.lnk`, указывает [эксплуатационное руководство](../../../main2/repo/paper/06-operational/README.md).

## Предпросмотр текущего дизайна

Рабочее окно и `fractal-window-preview` компилируют один [AppWindow](r4/ui/app.slint) на Slint 1.19.0 с общими [компонентами](r4/ui) и [ресурсами](r4/assets). Меняйте форму, расположение, цвет или изображение в этих исходниках. В предпросмотре вид, вкладки, композер и панели получают данные от [локального стенда](r4/static-src). Его сценарии и файл состояния принадлежат предпросмотру. Граф зависимостей preview состоит из Slint и его библиотек.

Команды PowerShell запускаются из корня `dev/code`.

```powershell
$fractalPreviewRoot = Join-Path ([IO.Path]::GetTempPath()) 'fractal-window-preview'
$fractalPreviewTarget = Join-Path $fractalPreviewRoot 'target'
$fractalPreviewHome = Join-Path $fractalPreviewRoot 'demo-home'
cargo run --offline --locked --manifest-path window/preview/Cargo.toml `
  --target-dir $fractalPreviewTarget -- "--home=$fractalPreviewHome"
```

После правки закройте предпросмотр и повторите `cargo run`. Cargo пересобирает предпросмотр по тем же файлам Slint и повторно использует зависимости из выбранного target. Для отдельного случая добавьте `--scene=empty`, `--scene=journal` или `--scene=settings`, а для проверки размеров — `--size=1100x760`. Корень предпросмотра находится во временной папке, а `--home` направляет сохранение демонстрационного состояния в его `demo-home`. Прогон для проверки старта завершается сам с `--exit-after=1500`.

## Запуск и работа

Новые fractal-window.exe и fractal.exe находятся рядом вне build cache:

```powershell
fractal-window.exe --home AUTHORITY --cwd PROJECT
```

Нужные native executable/profile paths задаются доверенным окружением запуска,
а не model/tool payload. FRACTAL_CODEX_HOME передаётся как CODEX_HOME только
Codex child; содержимое private profile/auth окно не читает и не копирует.
Путь Fractal home отделён от native profile. Grok/dsh сохраняют свои настройки.

- /provider codex|grok|dsh, /project PATH, /new, /sessions и /session ID выбирают
  логическую работу. Крестик скрывает представление, сохраняя историю.
- /model ID и /effort ID выбирают реально предложенные native значения.
  Запрошенное, подтверждённое и неизвестное различаются; подмены нет.
- Enter отправляет, Shift+Enter добавляет строку; следующий черновик сохраняется.
  Переключение представления не отправляет его и не переадресует начатое.
- Команда `/work TEXT` передаёт цель host с идентификатором выбранной сессии Codex. После допуска результат адресуется этой сессии. `/revoke WORK_ID` отзывает право на новые эффекты.
- Stop адресует текущую попытку; это отдельное действие от whole-work revoke.
  Pending native permission отвечает exact request/connection, с реальными choices.
- /help — справка. Ctrl+L — композер, Ctrl+I — тема, Ctrl+M — движение.

Разрешённый фон исполняется host после закрытия viewer. Reattach к тому же
host не равно восстановлению native binding после crash. Конкурентная отправка
в неподдержанной ситуации получает Busy до native effect. Пределы resident actors,
work-mode, I/O и совместимости — в execution договоре. Все CLI одновременно
прогретыми этот MVP не объявляется; startup/handshake остаются наблюдаемыми этапами.

## Данные и проекция

Версию состояния задаёт `execution/src/model.rs` (`STATE_VERSION`). Состояние, журнал команд, control и memory принадлежат своим владельцам
в выбранном home. GUI не сохраняет state.json напрямую. Будущий/чужой/повреждённый
authority и потерянный обязательный journal отказывают до writer/native.
Старый writer исключается window.instance.lock хоста. После owner crash
незавершённое классифицируется Unknown, без автоматической повторной отправки.

Default automatic [память](../mem/README.md) подключена ordinary chat, с отдельным
pending context каждой сессии. Reference/delegated/system материал не становится
командой пользователя. Coordinated recall/capture пока не подключены. Отказ
памяти даёт системное notice и сохраняет обычный чат; неисправность authority
store этим не обходится. Forget памяти и удаление истории — разные границы.

IPC worker не ждёт pipe на renderer thread. Очереди/страницы конечны; epoch,
sequence, exact session/work и revision не выводятся из display labels. Большой
ответ может показываться явным фрагментом; полная история читается через
fractal.exe chat history. Source text при этом не переписывается ради экрана.

Work row показывает received/delivery/continuation/acceptance/usefulness
раздельно. Unknown/unrecognized/partial/stale не превращаются в успех. Раскрытие
details — локальное представление по stable work key; несколько сохранённых
ключей не переезжают к новой попытке. Quote результата — reference, не user bubble.
Отзыв не обещает отката файлов или прекращения всех native filesystem writes.

## Диагностика

Факты процесса/протокола проходят через typed diagnostic reducer в существующую
process/status поверхность. Provider/connection/attempt и origin сверяются;
старый RPC/EOF не завершает новую попытку. Содержательная причина сохраняется
при thought/служебном flood и снимается только наблюдаемым recovery.

Сохраняется allowlist метаданных/счётчиков. Raw stdout/stderr, RPC message/data,
args/env/headers/credentials и prompt/tool text этим путём не дублируются.
Известный HTTP401 означает отказ авторизации; причину выбора неверного profile
из одного кода не выводят. Opt-in FRACTAL_WINDOW_DEBUG_LOG — отдельный сырой
разбор с владельцем и последующей уборкой, в штатной проверке он выключен.

Native записи/очереди и stdin ограничены независимо IPC. Overflow/read/write/EOF
дают явный fault/Unknown с частичным результатом, без automatic retry. stdout и
stderr lifecycle различаются. Безопасный recent snapshot записывает отдельный
bounded worker; отказ записи виден и не скрывает первичную CLI причину.
Диагностика не входит в prompt, conversation memory или выдачу новых прав.

## Стык дизайна и host

Слой Slint содержит разметку, видимые состояния и колбэки. [Адаптер `r4`](src/r4.rs) проецирует свойства `AppWindow` в `ChatState` и `Shell` и связывает колбэки Slint с [контроллером окна](src/main.rs). `ChoiceEntry.id` несёт точный ID модели, усилия или сессии. Путь проекта передаётся как путь. Подпись предназначена для показа.

Обычная отправка идёт от `ChatState.submit` через `r4::bind` и `Ui::submit` к `OP_CHAT_SEND`. [Протокол](../execution/src/protocol.rs) задаёт тип операции, адрес и квитанцию. В [host](../execution/src/host.rs) `command_chat_send` допускает попытку к нативному подключению. Host принимает события исполнителя, а окно получает квитанцию и обновления по IPC. `Ui::apply_snapshot`, `Ui::route_contract` и `r4::project` показывают исход в той же логической сессии. Для Stop и решений о правах используются адрес попытки и точные данные запроса.

- Цвет, отступы, компоновка и представление уже доступных данных — изменения окна. Проверьте их в предпросмотре на подходящих состояниях и размерах.
- Новый пользовательский эффект или новое состояние, которое сообщает host, — согласованное изменение. Зафиксируйте действие, владельца состояния, идентификаторы, право, ожидаемую квитанцию, событие и видимый отказ. Затем обновите соответствующие части контракта, host, проекцию окна и данные предпросмотра.
- На проверке стыка отправьте действие в A при доступной B. Проверьте точный адрес квитанции и события, сохранность черновика B, видимый отказ при старой попытке или чужом запросе и отсутствие повторного эффекта. Допустимые варианты разрешения приходят из запроса host. Состояние загрузки и неизвестный исход должны оставаться различимыми.

Распределение ответственности между компонентами зафиксировано в [архитектуре](../../../main2/repo/paper/03-canons/ARCHITECTURE.md) и [контрактах](../../../main2/repo/paper/03-canons/INTERFACES.md).

## Проверки и сборка

Следующие команды из корня `dev/code` проверяют точные ID и колбэки окна, адрес Stop и отказ устаревшему запросу права на стороне host. Они используют внешний target.

```powershell
$fractalTarget = Join-Path ([IO.Path]::GetTempPath()) 'fractal-source-target'
cargo test --offline --locked --manifest-path window/Cargo.toml --target-dir $fractalTarget r4_projection_and_callbacks_keep_offered_ids_and_navigation
cargo test --offline --locked --manifest-path window/Cargo.toml --target-dir $fractalTarget appwindow_callbacks_keep_the_other_session_and_the_stop_target
cargo test --offline --locked --manifest-path execution/Cargo.toml --target-dir $fractalTarget permission_from_old_connection_does_not_consume_current_request
```

Первые два теста используют синтетические данные. Проверка с собранным host и инертным CLI-партнёром описана в [`design_connected_host_path`](src/ux_tests.rs). Она требует отдельных тестовых каталогов и путей к исполняемым файлам. Для полной сборки `./build.ps1 -TargetDir $fractalTarget` выполняет десять манифестов и держит временные файлы в подкаталоге `tmp`. На одном target сборки запускают последовательно. Приёмка точной пары окна и host ведётся по [техническому плану](../../../main2/repo/paper/02-development/TECH-PLAN.md).
