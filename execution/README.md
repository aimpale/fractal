# Общий вход Fractal и владелец исполнения

Новый состав проходит приёмку по [текущему поручению](../NEXT.md). Этот договор
описывает реализацию, а не заменяет её финальное runtime-доказательство.

`fractal.exe` — общий CLI и demand-started host; `fractal-window.exe` — клиент
этого же host. Один владелец logical state/journal/native input на явный home,
один control OwnerLease; [mem](../mem/README.md) не выдаёт control полномочия.
Slint и native модельные циклы остаются за своими границами. Общего ACP/MCP нет:
Codex app-server и собственные ACP входы Grok/dsh скрыты за native адаптерами.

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

Обычный чат поддерживает Codex/Grok/официальный dsh по фактическим native
capabilities. Каталог/effort/permissions не придумываются по имени провайдера;
запрошенное и подтверждённое различимы. Подача в stdin не remote ACK.

`work start` без selected session остаётся legacy `codex-dsh-private-v1`:
fresh private read-only Codex и official scoped workspace-write dsh, exact
whole goal, max 1 assignment, возврат `fractal_result` в тот private thread.
`from_session` адресует выбранную ordinary Codex session: official dsh
выполняет цель, результат возвращается в ту же logical session одним
`turn/start` уже присоединённого thread. Новый thread не открывается.
Grok и dsh как primary, а также worker кроме dsh, отказываются до grant.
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
result+outbox и same-binding return. Native received/accepted/observed,
continuation terminal и independent accepted/useful — разные факты. Пустое
независимое assessment не заменяется model self-report.

Host не принадлежит viewer-owned kill-on-close Job. Закрытие viewer не отменяет
разрешённое bounded work; reattach к тому же живому host поддержан. Native
children принадлежат host/private Jobs. Stop exact attempt, revoke новых
эффектов, adopted revoke, native terminal и физический exit различаются;
остановка не обещает отката файлов или остановки посторонних сервисов.

## Данные и пределы

Новый writer — state.version2; fresh explicit home, никакой in-place migration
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

Проверки/release используют один назначенный target с одним явным писателем:
путь и lease в текущем поручении/STATE, не новый target на каждый worktree.
После последнего release/proof consumer target удаляется; executable/proof
сохраняются отдельно. GitHub/main/private profiles/live homes не нужны для
сборки или приёмки. Native CLI использует штатную auth/profile самостоятельно.

Назначенный архитектурный договор — dev/sol/execution-architecture-20261113/CONTRACT.md;
точные кандидаты, версии/coverage, реальные negative/native/GUI proofs и SHA
поставки фиксируются в dev/sol/ACCEPTANCE-common-cli-ui-20261113.md после приёмки.

Будущий общий target и его жизненный цикл — [tools](../tools/README.md#общая-rust-сборка-и-окончание-хранения).
