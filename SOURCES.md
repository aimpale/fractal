# Источники по запросу, без архива в активном repo

**Последнее уточнение:** пользователь уже создал приватный aimpale/fractal и сообщил о подключении GitHub. Поэтому прежнее «создание repo пока не поручено» в старых документах не является текущей границей. Разрешена docs-only инициализация и подключение участников; продуктовая архитектура/реализация и очистка ПК этим не утверждаются.

Новая сессия не имеет автоматически доступа к исходному чату/ChatGPT Library/ПК. Не пытаться читать Library IDs как URL или локальные файлы. Публичные первичные файлы можно получить прямо по pinned URL; непубличные материалы запрашиваются у пользователя/исходной сессии/локального dsh. Автоматический мост между чатами не настроен.

Запрос достаточен в форме: **какое решение меняет → какой файл/раздел/ID/версия нужны → какой именно фрагмент/наблюдение требуется**. Не запрашивать весь корпус ради одного факта. Если доступного источника нет, сохранить неизвестное. После получения существенного нового факта обновить затронутую рекомендацию/статус в repo, не только дописать старый summary.

## Архивные опоры исходной сессии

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
| S11 | fractal-resume-20261108.md, v33 до этой передачи, libfile_2010a6adb7b88191b36ba1bbc5cfab66 | Только актуальное начало или конкретная историческая запись. Не читать весь многолетний журнал по умолчанию |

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
