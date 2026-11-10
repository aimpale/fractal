# RECON:synergy-landscape — судьба известных кандидатов

Задание требует не только нового поиска, но и учесть весь известный shortlist: каждому ключу/семейству — судьба. Ниже 27 ключей `RECON:*` из `design/items/*.jsonl` и их фактическая судьба в DSH-07/r2. «Не выбрано» не означает «плохо»; это значит, что для текущего потребителя/первого среза нет достаточной выгоды или проверки.

| Ключ | Что это | Судьба DSH-07/r2 | Причина/граница |
|---|---|---|---|
| `RECON:ACE` | Agentic Context Engine, playbook | **использовано как свидетельство**, не выбрано | prompt-level, n=10; может быть позже для policy search, не для первой памяти |
| `RECON:Agent-G2` | RL prefix allocation | не выбрано | нет общего dsh-адаптера; API DeepSeek не обучается от repo; 8GPU/reward параметры |
| `RECON:Cargo` | Cargo fingerprint/cache | использовано как объяснение build-cache, не продуктовая политика | общий cache по одному HEAD не обоснован; сборка/verdict — разные объекты |
| `RECON:GEPA` | textual candidate + evaluator | использовано для §6, не выбрано | цена evaluator/100–500 evals; нет Fractal task set |
| `RECON:LangGraph` | checkpoint/durability | не выбрано | task/checkpoint и опыт различаются; свой Rust-хост проще |
| `RECON:Luvus` | coordination/window reference | **исключено из вывода** | прочитан только README blob; код/интеграция не проверены |
| `RECON:Moka` | in-process cache `get_with` | использовано как семантика exact cache, не первый срез | single-flight/TTL полезны позже; не знает прав/статуса |
| `RECON:PEP723-uv` | deps рядом с процедурой | не выбрано | будущий runner; двум stdlib supervisor bindings не нужен |
| `RECON:Reasonix` | engine/interfaces/cache-shape | не выбрано | DSH delegation child без followup/parent context; permission ≠ Fractal права |
| `RECON:Recuris` | work memory vs experience | не выбрано | model не назначает DONE/BLOCKED; carrier activation не доказана |
| `RECON:Reddit-harness` | screenshot/идея облегчения | **исключено** | только screenshot, метрики/код не проверены; идея не заменяет обязательное свойство |
| `RECON:Redis-LangCache` | exact/semantic prompt cache | использовано для §5.5, не выбрано | TTL/сходство ≠ актуальность; semantic cache обходит статус/провенанс; `refresh_ttl_on_hit` опасен |
| `RECON:Temporal` | durable workflow/exactly-once | не выбрано | cancel/retry не политика Fractal; сервер оправдан distributed, не локальным циклом |
| `RECON:acpx` | ACP session owner/lifecycle | **обновлено** (f09), не выбрано как зависимость | Node/runtime/store; альтернативный ACP-sidecar; первый срез — прямой CLI |
| `RECON:adaptive-work` | adaptive minimum-sufficient execution | **использовано/обновлено** (f10) — основа §6 | E3/BATS/SPLIT; scalar depth отклонён; нужен task set/oracle |
| `RECON:architecture:checkpoint-library` | library continuation | не выбрано | цена модели исполнения/tool adapters; LangGraph не автоматичен |
| `RECON:architecture:host-minimal` | достаточный host + малый цикл | **использовано** — основа гибрида B | сохраняет native/права/опыт; цена контроллера/журнала |
| `RECON:architecture:workflow-service` | durable workflow service | **исключено для первого среза** | operations/replay/versioning дороже локального цикла; нет distributed consumer |
| `RECON:graph-memory-market` | Graphiti/Zep temporal graph | **обновлено** (f11); семантика используется, зависимость нет | нет code graph/bus/прав; LLM/telemetry/удаление-summary; SQLite+FM достаточно |
| `RECON:market-frameworks` | MAF/Pydantic/ADK/DeepAgents | **обновлено** (f09), **исключено как execution core** | владеют model/tool loop; native dsh/Grok требует адресной интеграции |
| `RECON:market-native-hosts` | T3/OpenHands | **обновлено** (f09); T3 — главная альтернатива A, OpenHands A2 | T3 ближе всего к целому составу; OpenHands без окна и auto-approve прав |
| `RECON:policy-evolution` | GEPA/DSPy/ACE/HarnessFlow | **обновлено** (f10); HarnessFlow снят | HarnessFlow — не harness-search; GEPA/ACE только после evaluator |
| `RECON:session-work-dsh` | DSH controls | **использовано** | effort/plan/Goal/subagent/compaction — отдельные; depth service нет |
| `RECON:session-work-grok` | Grok controls | **использовано** | plan mode = permission/phase; delegates/recursion, goal/budget отдельно |
| `RECON:session-work-history` | исторические depth/check_level/mode | **использовано/уточнено** | depth 0–3 — передача; check_level — проверка; mode — preset; не сессионная глубина |
| `RECON:session-work-opencode` | OpenCode agent schema | **использовано как comparator** | model/system/steps/permissions; mode — роль, не level effort/depth |
| `RECON:synergy-landscape` | whole-composition shortlist | **использовано как рамка; обновлено** | добавлены T3/OpenHands/Graphiti/E3/BATS/SPLIT; выбор — §5 |

## Семейства, которые не удалось закрыть

- **Zep managed / Cognee** — не аудированы как runtime; Graphiti-код прочитан, managed-цена/лимиты нет.
- **Letta** — repo переехал, живой код в `letta-code` (TS), V1-сервер в `archive`; пинить нечего без выбора версии.
- **LangCache managed** — страница в JS, SDK виден только как extra RedisVL; TTL/цена/порог не подтверждены.
- **SPLIT** — код не выпущен; только формула/эмпирика.
- **E3** — лицензия в repo root отсутствует (404), обобщение за пределами gpt-4o/симулятора не доказано.
- **BATS** — данные gated, лицензия не указана.
- **T3 dsh ACP / Grok ACP first-party** — docs/адаптер, не live; на этом ПК профиля `acp` нет.
- **OpenHands Windows/права** — `request_permission` auto-approve; runtime не проверен.

Это не «пропущенные ключи», а точные границы; каждый известный ключ получил судьбу выше.
