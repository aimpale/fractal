# Источники и адресные опоры

Текущее состояние — [NEXT.md](NEXT.md), порядок чтения — [PARTICIPANTS.md](PARTICIPANTS.md). Здесь происхождение и адреса; исторические слова «сейчас/дальше» не являются действующими поручениями.

**Уточнение о repo:** пользователь уже создал приватный aimpale/fractal и сообщил о подключении GitHub. Поэтому прежнее «создание repo пока не поручено» в старых документах не является текущей границей. Инициализация завершена; текущее распределение задают CONTEXT/PARTICIPANTS; продуктовая архитектура/реализация и очистка ПК этим не утверждаются.

Новая сессия не имеет автоматически доступа ко всем исходным чатам/ChatGPT Library/ПК; доступные коннекторы проверяются по задаче. Не пытаться читать Library IDs как URL или локальные файлы. Публичные первичные файлы можно получить прямо по pinned URL; непубличные материалы запрашиваются у пользователя/исходной сессии/локального dsh. Полного автоматического моста между чатами нет; рабочий снимок переносится по методике, входящие PR проверяет отдельная read-only автоматика. Выбранные рабочие опоры теперь доступны прямо в context/reference/; для них пересылка пользователем больше не нужна.

Запрос достаточен в форме: **какое решение меняет → какой файл/раздел/ID/версия нужны → какой именно фрагмент/наблюдение требуется**. Не запрашивать весь корпус ради одного факта. Если доступного источника нет, сохранить неизвестное. После получения существенного нового факта обновить затронутую рекомендацию/статус в repo, не только дописать старый summary.

## Продолжение сессий и харнес пользователя — S20

[Приёмка контекста и границы переноса](MIGRATION-REVIEW.md), [инструкция проекта/рабочий порядок](method/README.md). Операционный статус — dev:NEXT; main хранит принятый снимок. Краткий [fractal-resume-20261108.md](https://chatgpt.com/library?file_id=libfile_2010a6adb7b88191b36ba1bbc5cfab66&account_id=personal) — изменяемый запасной маршрут, **не S11 и не полная история**. Новая сессия сначала проверяет продолжение; предложение первого продукта само не запускается.

Первичка пользователя [ХАРНЕС.md](https://chatgpt.com/library?file_id=libfile_fde3_f-1cf93af5a5bc8191bf649897869078db_f6e1c366b8688191a2d917a48d2fc6ab&account_id=personal), редакция 5 от 11.10.2026, 57877 байт, SHA256 `1b65391939aaf17efc1ca524b66146aadd15ca79ba80048a11312094a1f51c45`. Историческая предложенная методика FractalOS; полезные механизмы и непринятое отделены в MIGRATION-REVIEW. Старые CLI/замки/права не становятся текущими по ссылке. Полный текст не дублируется в repo и не читается перед каждой правкой.

## Общий метод и автоматика GitHub — S19

[Общая полка](method/README.md), [разбор GrokBot/инфраструктуры](reports/github-automation-20261110/REVIEW.md). Первичка пользователя — [GrokBot-Token-Usage.pdf](https://chatgpt.com/library?file_id=libfile_568b150050b08191807fb3a92ab2fccd&account_id=personal), SHA256 `36cab46d5fbe68149dccdf34cbbc8f5d853497e0d0f0779afabee6adc4934618`. Действующая подготовленная задача — [DSH-06](tasks/DSH-06-ci-and-return.md) с [явным дополнением](tasks/DSH-06-integration-addendum.md); публикация дополнения не доказывает доставки. Прежний аудит метода 10.11 о созданном таймере — история своего момента; текущее решение о паузе и событийном порядке — здесь и в NEXT.

## DSH-05 — активация, Context7 и завершение разрешённой очистки — S18

[RESULT](reports/dsh-ready-20261110/RESULT.md) / [REVIEW](reports/dsh-ready-20261110/REVIEW.md), исходная ветка `dsh/prepare-dev-20261110@c60f7d2e35221313699fbbdba50657cc233d97e7`. ZIP пользователя сопоставлен с Git; полный исходный текст/свидетельства сохранены в исходном commit. При импорте закреплены исторические ссылки, два hashes-файла в Git имеют LF. Context7 закрыт; Conda сохранена по конкретным потребителям. Адресные хвосты restore/хеша/полного GUI-цикла — в REVIEW; техническое предложение продукта не принято.

## Аудит метода и текущий учёт намерений — 10.11.2026

[Результат аудита](reports/method-audit-20261110/REVIEW.md) связывает текущие repo-опоры, внешний краткий вход/холодный журнал, найденные потери и реальную автоматизацию. [OBLIGATIONS](OBLIGATIONS.md) — ожидающие действия с условиями возврата; это не ещё одна копия NEXT.

Закрытые поручения DSH-00…04 и прежний DSH-CONNECT выведены из рабочего дерева. Их тексты доступны в [истории задач на момент аудита](https://github.com/aimpale/fractal/blob/4dd3c56e61055860e21b64f4df060793f7390ec1/tasks) и по историческим ссылкам ниже. Сдачи/приёмки и нужные основания сохранены. Старые указания внутри снимков не возобновляются автоматически.

## Выбранные опоры, доступные в repo

Это справочные снимки, не отдельный текущий план и не принятая архитектура. Читать нужный раздел под конкретное решение. Последние прямые сообщения пользователя и актуальные корневые CONTEXT/NEXT имеют приоритет. В снимках возможны исторические формулировки: «repo ещё не поручен», «сначала P2», прежний порядок P1/L; они не отменяют выполненное подключение и нынешнюю границу. Указанная версия 0 у неизменявшихся отчётов — сохранённая метка исходного файла; read API возвращает для этих отчётов version_id=null, поэтому её не выдаём за отдельную серверную аттестацию.

У каждого файла есть явно помеченная обложка справочного снимка. SHA256 в таблице относится к исходному файлу **до** добавления обложки, не доказывает смысловую приёмку.

| Код | Копия в repo | Источник | SHA256 исходного текста |
|---|---|---|---|
| S2 | [change-proposals-v12.md](context/reference/change-proposals-v12.md) | fractal-change-proposals-v0.1-20261108.md, версия 12 | `7059e4c94b97ddcf92693f8f78b9e7d2d4ec9a1df2891005993d576c91d1df2b` |
| S3 | [open-decisions-v7.md](context/reference/open-decisions-v7.md) | fractal-open-decisions-20261108.md, версия 7 | `7241e40acf57eed7a15e846416eb429f03a3fa8654b300cfcf683eea72678c07` |
| S4 | [slice-plan-v6.md](context/reference/slice-plan-v6.md) | fractal-slice-hypothesis-plan-20261108.md, версия 6 | `9cc3c853330fffbfad05b8516674e2d1b85a8c40de02a96438f62411be5c366a` |
| S5 | [data-map-v3.md](context/reference/data-map-v3.md) | fractal-data-map-v0.1-20261108.md, версия 3 | `8fc03147dff4b01b04cf2e0e366c38b10b7a509ac0bf46b19682eb210757a04b` |
| S6 | [audit-review.md](context/reference/audit-review.md) | fractal-audit-review-20261108.md, версия 0 | `a24ffc4c00daece804067c6f3684f7ec892982171c8d49e7348cf3819ffc3e59` |
| S7 | [local-prep-review.md](context/reference/local-prep-review.md) | fractal-local-prep-review-20261108.md, версия 0 | `062eb408a700b358dbe4ff21d13ced8536c0b5a8f9103062886fa20e11d484dc` |
| S9 | [python-transition-review.md](context/reference/python-transition-review.md) | fractal-practical-next-step-review-20261108.md, версия 0 | `92830cdd9e96dbc86f11fd45d0284827951d27d20610bb05b8943fe003d735fd` |

S1: [requirements-v17.md](context/reference/requirements-v17.md) — выбранные §1.1–§1.4 концепции v17, включая U01–U33 и определения. Полный снимок v17 теперь также доступен в context/reference/functional-concept-v17.md; читать нужный раздел.
S12: [legacy-execution.md](context/reference/legacy-execution.md) — адресные выдержки старых контрактов по CLI/fc talk и снятию ACP, с пином и происхождением. Это историческая опора, не принятые правила нового Fractal.

## Два кандидата по запросу пользователя — 10.11.2026

[Redis LangCache и Agent-G2](reports/candidates-20261110/REVIEW.md): официальные источники, закреплённые версии RedisVL/Agent-G2, выбранные кодовые цепочки, лицензии прочитанных репозиториев и условия применимости. Статическое исследование; установки/benchmarks не выполнялись. Это исследовательская опора, не новый исполняемый этап.

## DSH-04 и проверка сохранности контекста — S17

[RESULT DSH-04](reports/dsh-detach-20261110/RESULT.md), исходный commit `b7fc976399d76c28c229ec89d8c08960e3e3de48`; [приёмка](reports/dsh-detach-20261110/REVIEW.md). Дополнительные diff/hashes/verify из присланного ZIP опубликованы рядом как полученные свидетельства, с указанными в REVIEW пробелами.

10.11.2026 сверены 14 справочных Markdown-опор из context/reference с доступными файлами прежнего переноса: 13 совпали побайтово, original-assignment отличается только завершающим переводом строки. Полный functional-concept-v17 содержит исходные 179105 байт концепции без изменения после справочной обложки. Сохранены назначение, U01–U33, C01–C12, карта данных, развилки, лёгкий/сложный пути и исследовательские варианты. Поздние прямые указания обновляют рабочие файлы; эта проверка не доказывает, что каждое полезное соображение любой старой переписки уже выделено.

Полные исходные архивы/код/сырые логи и визуальные материалы целиком в новый repo не переносились. Для адресного возврата дополнительно индексируются:
- визуальный прототип/события Moon–Silver: `fractal-window-Moon-Silver-events-v2-sources.zip`, Library `libfile_3cecac0989ec81919aee1b3e95e24807`;
- первоначальный handoff: `fractal-handoff-20261107.zip`, Library `libfile_f7aa4452cc38819195b5b1b3410cfad3`;
- исходный корпус проверки: `fractal-context-check-6q-20261108.zip`, Library `libfile_f28a5fcfbf108191bff26027aa4b661d`;
- патентный архив: `fractalsystem патент.zip`, Library `libfile_4ad5ea0ff25081919a32294a84ecb1cd`; наличие архива не назначает патентные признаки обязательствами переписи.

Это указатели на личные материалы, не обещание доступа любому участнику. Нужный фрагмент запрашивается по зависимому вопросу; большие дубли в repo не добавляются.

## Приёмка DSH-03 и обратимая отвязка — S16

[RESULT DSH-03](reports/dsh-cleanup-handoff-20261109/RESULT.md), исходный commit `14cae5989598a3b260114d68806bd479144af235`; [REVIEW](reports/dsh-cleanup-handoff-20261109/REVIEW.md) от 10.11.2026. Подготовка принята с адресными поправками; общая группа удаления не утверждена. Последние уточнения пользователя отдельно разрешают убрать Topstickies и подтверждённые дубли, сохраняя только разные логи. [DSH-04](https://github.com/aimpale/fractal/blob/4dd3c56e61055860e21b64f4df060793f7390ec1/tasks/DSH-04-detach-dsh.md) фиксирует выданный объём; актуальная приёмка и состояние — NEXT.md. Частный архив непосредственно архитектором не проверялся.

## Восстановленная точка — S15

[Рабочий контекст после прерванной сессии](reports/session-recovery-20261109/CONTEXT.md): последние указания пользователя, ручная методика, принятые результаты и открытое. [DSH-03](https://github.com/aimpale/fractal/blob/4dd3c56e61055860e21b64f4df060793f7390ec1/tasks/DSH-03-cleanup-handoff.md) — полученное подготовительное поручение; его RESULT/REVIEW и поручение следующего исторического этапа DSH-04 указаны в S16. Исходная опора восстановления — main `91c5306b2859afafca4d5c801ba8bb2452a96ec2`; это не commit нового восстановления.

## Историческая проверка и подготовка очистки — S14

[Сохранённый снимок и границы](reports/pc-cleanup-20261109/STATE.md): прежнее чтение через RDC, найденный CLI и однословная headless-проба. [DSH-02](https://github.com/aimpale/fractal/blob/4dd3c56e61055860e21b64f4df060793f7390ec1/tasks/DSH-02-preserve-before-cleanup.md) сохраняется как исходное поручение; его распределение ролей заменено DSH-03. На момент исторического STATE эти результаты не были подтверждены. Последующий DSH-03 сообщил о проверенных адресных следах и новом архиве; принятый объём и неизвестное — S16. Старые команды не повторяются вслепую.

## Последняя локальная подготовка — S13

DSH-01: [основной результат](https://github.com/aimpale/fractal/blob/e8ce15cba208d0d766c0be7e1aad4d2667d9e113/reports/dsh-parallel-prep-20261109/RESULT.md), приложения [A](https://github.com/aimpale/fractal/blob/e8ce15cba208d0d766c0be7e1aad4d2667d9e113/reports/dsh-parallel-prep-20261109/evidence/A-python-checks.md) / [B](https://github.com/aimpale/fractal/blob/e8ce15cba208d0d766c0be7e1aad4d2667d9e113/reports/dsh-parallel-prep-20261109/evidence/B-cleanup-checks.md), commit `e8ce15cba208d0d766c0be7e1aad4d2667d9e113`. [Проверка архитектора](reports/dsh-parallel-prep-20261109/REVIEW.md) задаёт принятый объём и поправки R1–R5. Это подготовка, не разрешение менять среду/удалять и не проверка механизмов Fractal.

Самодостаточный исходный ZIP `DSH-01-parallel-prep-20261109.zip` — `libfile_693157570ce481919037fcf40cb4415f`, SHA256 `27c01336ddde0bedcc266abb3bfff1081f773c27744cffc13b91dd14eb2ef545`; основные выводы/поправки доступны по ссылкам выше. Не читать старые источники заново без зависимого вопроса. Минимальная достаточная приёмка и условия конкретного действия различаются.

## Остальные архивные опоры исходной сессии

| Код | Документ и версия на момент передачи | Что запрашивать |
|---|---|---|
| S1 | fractal-functional-concept-v0.1-20261108.md, v17, Library libfile_5df58dd1c700819191e957d72fc4cd3e | §1.2 U01–U33, §1.4 определения; нужный сквозной пример/обязанность |
| S2 | fractal-change-proposals-v0.1-20261108.md, v12, libfile_f0eff23d9158819187ecad72e0176ef3 | C01–C12: основания, зависимости, альтернативы, условия изменения |
| S3 | fractal-open-decisions-20261108.md, v7, libfile_7b95d337000c8191a3cdb4d9f0df0bbf | Одна из 18 развилок, её статус/момент решения |
| S4 | fractal-slice-hypothesis-plan-20261108.md, v6, libfile_7600c86867888191a147a0774bbb24ee | Лёгкий/сложный случаи и границы доказательств, не разрешение запуска |
| S5 | fractal-data-map-v0.1-20261108.md, v3, libfile_6cb70bcc99c08191a143ebc1b1dcbcd6 | Назначения данных, зависимости, удаление/неиспользование/след, сквозные случаи |
| S6 | fractal-audit-review-20261108.md, libfile_766ae1f4efa88191b8f68537ffa8728b | Реальные основания старых гейтов/контекста и границы статических выводов |
| S7 | fractal-local-prep-review-20261108.md, libfile_5280c214bf108191aec3be190b34ac09 | Локальная готовность L/P1/P2; чего dsh не доказал поведением |
| S8 | dsh-python-env-transition-prep-20261108-result.zip, libfile_b392be2b7fec81919f75856e23301c01 | REPORT/TRANSITION-PLAN и конкретные evidence/01,02,04,10. Не принимать план целиком |
| S9 | fractal-practical-next-step-review-20261108.md, libfile_ee431e130db88191af8732c7dd3bbf73 | Поправки к S8; две привязки надзирателя, сохранение payload и ограниченный первый переход |
| S10 | fractal-ontology-sqlite-code-recon-20261108.md, libfile_41a9f9e8bf208191819ea0f9b63d043b; evidence ZIP libfile_da3eaea9a804819192fc4f473bb7c0a9 | Auto Ontology/SQLite/Voyager; точные выбранные исходники и ограничения |
| S11 | [fractal-session-history-20261108-v34.md](https://chatgpt.com/library?file_id=libfile_36487f411bb48191b9c0a5263d6d67b1&account_id=personal), сохранённый холодный журнал v34 | Не изменяемый краткий вход. Полный файл 245676 байт, SHA256 `d735c443460a73a19c59d50accf1b6a057336b758026193f551d39c4374573e3`; исходный текст до обложки 244848 байт, SHA256 `e80bffb369679c5965aa71ad6d74caef33768f0f2e812107ae901326790e05d3`. Его историческая обложка ещё ссылается на main; актуальный маршрут задаёт dev:NEXT/методика. Это сохранённый журнал, не гарантированный дословный экспорт всех чатов; охват — MIGRATION-REVIEW |

Оригинальный корпус: fractal-context-check-6q-20261108.zip содержит README, CONTEXT-CHECK-6Q.md и handoff/. Отчёт — исследование, не приёмка. Дистилляция содержит найденные искажения, параллельные исправления не сведены/не приняты независимо. Нельзя накладывать их вслепую. Для первичного требования запрашивать конкретный документ и раздел/ID; отсутствие файла/доказательства не равно отсутствию пользы.

Старые пины первичной сверки: FM 204dd478889e1a277790cc023d91a691b3fe4e44, FC a309c7c48700d0bb1cce8b0a46ebafee3f647ffa. Они не назначают обязательную совместимость. Факт lifecycle.rs/evidence.was не использовать без точной версии/строк относящегося к выводу кода.

## Публичные источники последней разведки

- RECURIS: https://github.com/Gen-Verse/Recuris/tree/7d3745ab787b1206ccd981cb1511100476097266 ; gate.py и gates.py в src/recuris/metaagent/, skillmemory.py и wm/schema.py; docs/skill-memory-format.md.
- Reasonix: https://github.com/esengine/DeepSeek-Reasonix/tree/643bbad2b315752bf158ca7d45f4ab4d342e47f7 ; docs/DSH.md, CHECKPOINTS.md, internal/runtime/agent/cache_shape.go. Другая ветка/релиз требуют отдельного указания.
- ACP: https://github.com/agentclientprotocol/agent-client-protocol/tree/7441d106a853682cce61d2dd7db54123e4b9a477 ; README.md, LICENSE и schema/v1/schema.json, определения SessionCapabilities, AgentCapabilities, ResumeSessionRequest, CancelNotification, StopReason, RequestPermissionOutcome, KillTerminalRequest, ReleaseTerminalRequest. Статический контракт стандарта, не подтверждение поддержки установленным dsh.
- Происхождение Reasonix: https://api-docs.deepseek.com/quick_start/agent_integrations/reasonix/ → пакет reasonix → repository в https://registry.npmjs.org/reasonix/latest . npm latest изменяемый указатель; получено 2.58.0, gitHead 847d4505948a5b119a8901c8ba8f4a9fb000a2e6.
- Codex Cloud: https://learn.chatgpt.com/docs/cloud ; работа с выбранными repo/окружением, каждый task со своим workspace. Это документация продукта, не доказательство автоматического обмена с нашим чатом.
- Инструкции Codex: https://learn.chatgpt.com/docs/agent-configuration/agents-md ; короткий текущий AGENTS не отменяет более приоритетных правил среды. Проверить фактически применённые инструкции, не обещать изоляцию одним Markdown.

RECON.md — краткая оценка. Точные выбранные файлы последней разведки скачаны в исходной сессии, не включены в новый repo, чтобы не давать модели по умолчанию старый/чужой код. Их можно запросить по commit/path.

## Ранее изученные Cloud-средства — справка, вне текущего поручения

- https://learn.chatgpt.com/docs/plugins — состав плагинов и различия поддерживаемых поверхностей; plugin hooks не поддерживаются в cloud-orchestrated ChatGPT Work. Установка в каталоге не развёртывает локальный скрипт на ПК или в другом executor.
- https://learn.chatgpt.com/docs/extend/mcp — локальные Codex clients и hosted plugin tools различаются; локальные MCP/конфигурация не автоматически доступны Cloud. Возможности конкретной сессии проверяются по реально появившимся инструментам/соединению.
- https://learn.chatgpt.com/docs/environments/modes — Cloud task имеет своё рабочее окружение; локальные файлы/процессы/браузерные сессии/VPN не переносятся автоматически. Правка файлов task не обновляет reusable environment.
- https://developers.openai.com/api/docs/guides/custom-mcp-server — пользовательские удалённые MCP-инструменты и вариант Secure MCP Tunnel. Это возможный способ доставки инструмента, не готовый адаптер dsh и не выбранная реализация.
- https://learn.chatgpt.com/docs/learn/best-practices — добавлять инструменты под реальный повторяемый путь; scoped skills вместо длинных повторяемых поручений.

На прежней проверке каталога GitHub был уже доступен, OpenAI Developers и Context7 — кандидатами на установку. Позднее Context7 подключён в исходном чате архитектора; это не подключает его автоматически к локальному dsh. Remote Desktop Commander рассмотрен по README/SECURITY как кандидат на ограниченную пробу, на ПК не испытывался. Актуальный следующий шаг — в NEXT.md. Предыдущий поиск dsh/DeepSeek и SSH/terminal не установил готового варианта; каталог не исчерпывающий. Процент экономии токенов и работоспособность локальных подключений не установлены.

## Ранее изученный CLI dsh → Cloud — проверено по документации, не текущий план

- https://learn.chatgpt.com/docs/cli/reference §codex cloud / codex cloud list: запуск новых облачных задач и список с id/url/status/updated_at/environment_id, `--json`, `--env`, `--limit`; команда отмечена Experimental. Это контракт документации, не проверенное поведение установленного на ПК клиента.
- https://learn.chatgpt.com/docs/auth §OpenAI authentication: Cloud требует входа через ChatGPT; `codex login` открывает штатный вход, `codex login status` показывает режим. API-ключ относится к API/local workflows и не заменяет Cloud sign-in.
- https://learn.chatgpt.com/docs/cloud §Review and publish / Start a task: публикация окружения и запуск новой задачи — отдельные шаги. Создание/слияние PR не публикует окружение.

Это уточняет прежнюю рекомендацию интеграции: для dsh → Cloud сначала рассмотреть официальный клиент, а не создавать свой MCP-мост по умолчанию. Возможность отправлять follow-up в уже открытый независимый Cloud-чат этими определениями не установлена.

## Исходная цель и результаты прежних этапов

- [Первое поручение пользователя](context/reference/original-assignment.md) — первичный текст исходной цели и методики; оно не запускает чтение корпуса с начала.
- [Полная рабочая концепция v17](context/reference/functional-concept-v17.md) — функциональная карта, полный цикл, свидетельства/применимость, автоматика и история развилок; корневой CONTEXT/NEXT задают актуальные изменения.
- [Разведка и пересмотр предложений](context/reference/external-recon-and-proposals.md) — Cargo/Temporal/LangGraph/ACE/GEPA, версии, прочитанные цепочки, ограничения и условные рекомендации.
- [Адресная разведка лёгкой памяти](context/reference/light-memory-recon.md) — LangMem/Mem0, область/отбор/подача и цена зависимостей.
- [Auto Ontology, SQLite и код как память](context/reference/ontology-sqlite-code-recon.md) — роли/потребители, применимость, проверенные источники и границы выводов.
- RECON.md — последние RECURIS/Reasonix и справочная проверка ACP с версиями/адресами. Их выбранные первичные публичные файлы доступны по pinned URL выше; прочтение кода не равно проверенному поведению.
- [Завершённая сверка переноса](MIGRATION-REVIEW.md) и [первоначальная настройка dsh/GitHub](https://github.com/aimpale/fractal/blob/4dd3c56e61055860e21b64f4df060793f7390ec1/DSH-CONNECT.md) — история, не активные задания.

Ключевые рабочие результаты доступны в repo для адресного чтения; сырые ZIP, полные исходники старого продукта, runtime-логи и скачанные внешние репозитории не включены в чтение по умолчанию. Это не обещание, что каждый файл уже прочитан текущим исполнителем. Достаточное основание нужного вывода запрашивается по файлу/разделу/версии; отсутствие первички не повышается до принятия или отрицания функции.

### Происхождение дополненных текстов

SHA256 относится к полному исходному файлу до справочной обложки, не к доказательству смысловой приёмки.

| Исходный результат | Сохранённая версия | SHA256 исходных байтов |
|---|---|---|
| fractal-functional-concept-v0.1-20261108.md | 17 | `cdca85d435e95bc2e25da057d21654f4bccfef6e71f77f1df989232ad3b19bab` |
| fractal-recon-and-proposals-20261108.md | 0 | `675ff7f80136165c4dd0fc8783c9f70a51e0560524e79b873168361a377a9e67` |
| fractal-light-mechanisms-recon-20261108.md | 0 | `85aaa0065a4995e6502d68981dbacb5bc1db8e7a2da8033891ddc43280bbc05a` |
| fractal-ontology-sqlite-code-recon-20261108.md | 0 | `6b1c351d71d40b47a4dee6b76122d893ad9c370cf5ac537a3f7787c70b13863e` |
