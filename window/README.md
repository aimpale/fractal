# Fractal — окно общего исполнения

Окно Slint — клиент [общего execution host](../execution/README.md), того же,
которым пользуется fractal.exe. Native Codex/Grok/официальный dsh сохраняют свои
циклы, инструменты, модели и авторизацию. Окно показывает факты и отправляет
адресованные команды; state/control/native stdin принадлежат host.

Новый состав проходит финальную приёмку по [NEXT](../NEXT.md). Старая поставка
Desktop **Fractal** → dev/window-prototype/Fractal-diagnostics-20261112/Fractal.exe
и её Fractal-data сохраняются. Новый writer запускается отдельно, с fresh home;
старые данные не мигрируются. Точные новый ярлык/exe/home/source/SHA появятся
в текущем указателе и dev/sol/ACCEPTANCE-common-cli-ui-20261113.md после проверки.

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
- /work TEXT при selected ordinary Codex создаёт новую ограниченную сессию
  Codex read-only → official dsh workspace-write, exact whole task.
  Обычный чат не меняет native policy. /revoke WORK_ID отзывает новые эффекты.
- Stop адресует текущую попытку; это отдельное действие от whole-work revoke.
  Pending native permission отвечает exact request/connection, с реальными choices.
- /help — справка. Ctrl+L — композер, Ctrl+I — тема, Ctrl+M — движение.

Разрешённый фон исполняется host после закрытия viewer. Reattach к тому же
host не равно восстановлению native binding после crash. Конкурентная отправка
в неподдержанной ситуации получает Busy до native effect. Пределы resident actors,
work-mode, I/O и совместимости — в execution договоре. Все CLI одновременно
прогретыми этот MVP не объявляется; startup/handshake остаются наблюдаемыми этапами.

## Данные и проекция

Version2 state, command journal, control и memory принадлежат своим владельцам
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

## Договор для следующей редакции дизайна

AppWindow получает available-models/efforts/projects/sessions как
ChoiceEntry { id, title, detail }. Модель/effort IDs непрозрачны, project choice
использует путь, session choice — logical ID. Callback model-picked,
effort-picked, project-open, session-picked передаёт точный выбор controller;
native actor/право не выводятся из подписи. Композер, окружение, вкладки, themes,
pickers и mascot сохраняются при переносе принятого reference.

open-sessions/closed-tabs — представление реальных session ID. Закрытие вкладки
не удаляет данные. Process/status/context показывают известные факты;
context-known разрешает процент лишь при известном знаменателе.
permission-pending/can-allow-once/can-deny следуют protocol choices:
permanent allow не подменяет once, неизвестный вариант не угадывается.

Цветной diff рисуется только из реального structured payload; настоящий
неструктурированный detail остаётся текстом. Примеры preview не выдаются за live.
Ручное сжатие, attachments, музыка и новые product layers не объявляются
работающими без подключения. Native autocompaction остаётся функцией CLI.

## Проверки и сборка

UI правит Grok по принятому reference; Root проверяет состав, Windows build,
actual light/dark/compact кадры и реальные producer states. Prototype ZIP — не
patch. Конечные command/manifest/native/GUI proofs — в текущей Root приёмке;
старые результаты не принимают новый host автоматически.

Сборки всех Rust modules используют один назначенный target и явную lease,
см. [execution](../execution/README.md#разработка-и-свидетельства). Не создавать
новый полный target для каждого worktree. После последнего release/proof cache
убирается; executable/source/SHA и достаточное свидетельство сохраняются отдельно.

Будущий общий target и его жизненный цикл — [tools](../tools/README.md#общая-rust-сборка-и-окончание-хранения).

## Workbench design candidate (14 November 2026)

Navigation now has a dedicated left home: new session, search of the loaded
catalogue, project groups with nested conversations, and history reading.
The right rail opens background observation. The conversation header opens
the current CLI/permission inspector as “Параметры разговора”. Future
media or modules are not presented as active controls. The accepted composer
keeps attachment, input/send and CLI/model/effort selection only.
All three native selectors stay visible; unavailable catalogues produce
disabled labelled controls and reasons, without fabricated offered IDs.

The responsive sidebar adapts the official Slint 1.18.1 SideBar recipe. Standard
ListView and ScrollView own list/scroll behaviour; native PopupWindow owns
outside-close and focus restoration. Lucide 0.468.0 source SVGs and license are
included. See DESIGN.md for decisions, source references and function homes.

New UI state remains local to the viewer. Search filters only loaded catalogue
rows; “Показать ещё” loads real additional pages. Closing or narrowing a sidebar
does not recreate its content. Expanding project groups is separate from opening
a project. Project/session callbacks retain exact existing host identities.

`ux_tests::design_frames` renders the generated production AppWindow to owned
software buffers (explicitly synthetic QA content), without a desktop window.
`workbench_public_input_uses_rails_search_and_native_popup_keyboard` dispatches
public Slint events to that software window. Existing wire tests continue to
exercise the real window controller, including late replies, independent drafts,
project/no-project selection, requested configuration and exact permissions.
