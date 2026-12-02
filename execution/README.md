# Общий вход Fractal и владелец исполнения

Состояние продукта, условия приёмки и проверенные результаты доступны через [вход в бумагу main2](../../../main2/repo/paper/ENTRY.md).

`fractal.exe` — общий CLI и demand-started host; `fractal-window.exe` — клиент
этого же host. Один владелец logical state/journal/native input на явный home,
один control OwnerLease; [mem](../mem/README.md) не выдаёт control полномочия.
Обычный чат Codex использует app-server. В свободной вкладке Codex выбор dsh сохраняет логическую сессию и черновик. Для первого хода dsh host передаёт разрешённый контекст беседы в штатный `headless` через stdin. Собственный ID сессии сообщает dsh. Grok CLI открывает самостоятельную беседу в нативном режиме Plan и возобновляет её по точному UUID. Возврат инструмента с ошибкой отражается в исходе хода. Режим разрешает запись файла плана по правилам Grok. [Выбор CLI и профиль dsh](resources/native-dsh/README.md) Для отдельной беседы ML.AI выберите ML.AI в списке исполнителей. Адаптер читает ответ родного CLI в режиме Ask и продолжает ту же сессию по полному UUID. Модель и усилие задаёт профиль CLI. Для ответа, требующего входа, выполните предложенный самим CLI `mlai login`. При запуске можно указать `FRACTAL_MLAI_CLI` (путь к `mlai.exe` или `bin/mlai.mjs`) и `FRACTAL_MLAI_HOME`. Обычный ML.AI-чат не импортирует историю и разрешения другого исполнителя.

Общая инструкция комплекта доставляется через обычный Prompt. Сверка понимания и предложение агента остаются сообщениями в беседе. Фактическая выдача имеет свой разрешённый вход Control. [Инструкция](resources/GLOBAL-INSTRUCTIONS-v1.md) · [Граница подключения](../../../main2/repo/paper/03-canons/DELEGATION.md#что-подтверждено)

## Пользование

После принятой сборки оба executable находятся рядом вне disposable target.
Home обязателен; writable project и authority home не пересекаются. Например:

```powershell
fractal.exe chat send --home AUTHORITY --project PROJECT --provider codex --text 'Задача'
fractal.exe chat send --home AUTHORITY --session SESSION_ID --text 'Продолжение'
fractal.exe status --home AUTHORITY --json
fractal.exe chat history --home AUTHORITY --session SESSION_ID
fractal.exe work start --home AUTHORITY --project PROJECT --goal-file TASK --json
fractal.exe work status --home AUTHORITY --work WORK_ID --json
fractal.exe work inspect --home AUTHORITY --work WORK_ID --json
fractal.exe work stop --home AUTHORITY --work WORK_ID
fractal.exe work revoke --home AUTHORITY --work WORK_ID --reason 'Причина'
fractal.exe shutdown --home AUTHORITY
fractal-window.exe --home AUTHORITY --cwd PROJECT
```

`chat history` возвращает ограниченную JSON страницу; следующий cursor передаётся
файлом через `--cursor-file`. Техническая `command --op ...` принимает только
известные typed операции с explicit target/payload; это не eval и не выдача
произвольных полномочий. `--request-id` сохраняет один intent при сверке исхода.

Адаптер различает запрошенную настройку, подтверждение провайдера и неизвестный исход. Запись в stdin подтверждает только локальную отправку.

`work start` без selected session остаётся legacy `codex-dsh-private-v1`:
fresh private read-only Codex и official scoped workspace-write dsh, exact
whole goal, max 1 assignment, возврат `fractal_result` в тот private thread.
`from_session` указывает логическую сессию и её присоединённую нативную нить при выдаче. Условия адресного возврата и перепривязки получателя описаны в [Control](../control/README.md#supported-scope).

Session trust разрешает делегацию в потолке сессии; без trust нужен
`--authorize`. Новая session trust не наследует. Обычный чат планом не
становится. Shared/resumed coordinated origins и reconnect/replay
possibly-sent после crash остаются unsupported.

## Власть, исход и продолжение

Команда фиксирует exact project/session/work/attempt и host/connection epoch.
Переключение viewer не переадресует ранее выданное действие. Один request ID
с иными op/target/payload конфликтует; durable presend предшествует эффекту.
Потеря ACK или ошибка после possible send оставляет Unknown без automatic retry.

Control [фиксирует](../control/README.md) grant/assignment/attempt, atomic
result+outbox и return по logical work и authorized recipient. Native
received/accepted/observed, continuation terminal и independent
accepted/useful — разные факты. Пустое независимое assessment не заменяется
model self-report.

Host не принадлежит viewer-owned kill-on-close Job. Закрытие viewer не отменяет
разрешённое bounded work; reattach к тому же живому host поддержан. Native
children принадлежат host/private Jobs. Stop exact attempt, revoke новых
эффектов, adopted revoke, native terminal и физический exit различаются;
остановка не обещает отката файлов или остановки посторонних сервисов.

## Данные и пределы

Новый writer — state.version4; fresh explicit home, никакой in-place migration
старого Fractal-data. Legacy inspection offline/read-only; future/foreign/corrupt
authority или потерянный обязательный journal отказывают до writes/native.
State и control не объявляются общей SQL транзакцией; crash gaps консервативны.
Старый `window.instance.lock` удерживает host для исключения прежнего writer.

Windows named pipe local-only: peer OS user/logon/session, canonical home и
host epoch сверяются; handles/frames/queues/waits ограничены. Это cooperating
same-user boundary, не sandbox от враждебного процесса того же пользователя.
Native filesystem policy также сохраняет собственные ограничения.

IPC frame≤1MiB, whole snapshot≤512KiB, history page≤256KiB с UTF-8 fragments и
stale-cursor отказом при изменении текста. Проекция не переписывает durable
историю. Большое сообщение в окне может быть явным фрагментом; полное чтение
доступно через CLI history. Обычный input≤120000chars, work goal≤16KiB.
Journal≤64MiB с64KiB резервом вмешательства: после исчерпания normal budget новые
effects не допускаются, critical Stop/revoke/shutdown сохраняют ограниченный
аварийный путь с exact-target fences. Необозримое удаление dedup history запрещено.

Автоматическая память подключена ordinary chat по session context; reference/
delegated/system material не становится user memory control. Coordinated work
recall/capture ещё не подключены; наличие безопасного origin не закрывает этот
функциональный остаток. Неподдержанная память даёт notice/degraded ordinary chat,
не разрешает обход неисправности authority store.

## Разработка и свидетельства

Исходный host можно собрать отдельно через `execution/Cargo.toml`. Для полной сборки из корня `dev/code` используйте `./build.ps1 -TargetDir <внешний каталог>`. Проверки одного target запускаются последовательно. Штатная авторизация и профиль остаются у нативного CLI. [Договор стыка окна и host](../window/README.md#стык-дизайна-и-host) содержит адреса кода и выборочные проверки.

Договор от 13 ноября и результаты прежних поставок сохранились в истории dev. Принятые требования и факты main2 доступны через [бумагу проекта](../../../main2/repo/paper/ENTRY.md).

### Read a previous tool failure inside an ordinary Codex turn

The installed Fractal CLI can serve a synchronous Codex Bash `PostToolUse` hook for one registered project and one running Workbench. Use absolute paths in the reviewed hook definition. For example, a Windows entry in the chosen Codex profile's `hooks.json` is

```json
{
  "hooks": {
    "PostToolUse": [{
      "matcher": "Bash",
      "hooks": [{
        "type": "command",
        "command": "C:/Fractal/bin/fractal.exe codex-post-tool --home C:/Workbench --project C:/Projects/Example",
        "statusMessage": "Fractal project memory",
        "timeout": 5
      }]
    }]
  }
}
```

Use Codex `/hooks` to review and trust this exact command after choosing the paths. The status message identifies the live hook to Fractal. Disable it in Codex to stop delivery. The receiver uses the current native session, turn, call, directory and tool output digest. It consults existing project memory only for a confirmed nonzero command exit. A missing or withdrawn basis returns an empty object. A matching case adds historical evidence before the next model request. Command execution and permission decisions stay with the native provider.
