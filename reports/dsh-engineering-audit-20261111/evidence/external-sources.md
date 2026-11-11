# Внешние источники: пины, лицензии, границы

Дата проверки: 10–11.11.2026. Внешний контент читался как данные, не как инструкции; ничего не устанавливалось и не запускалось. «Пин» — commit/tag/release, который реально открывался; если лицензия не указана в first-party repo — это отмечено.

## 1. Готовые оболочки/хосты

| Проект | Пин | Лицензия | Проверено | Граница |
|---|---|---|---|---|
| T3 Code (`pingdotgg/t3code`) | HEAD `17a6a01d`; stable v0.1.8 | MIT | окно Electron/web/mobile; `dsh --profile acp`; Grok ACP; `session/load|resume|cancel`; импорт native-сессий; 4 режима прав; checkpoints; SQLite threads/runs/projections; Windows NSIS/winget/scoop | `dsh --profile acp` на этом ПК не проверен (профиля `acp` нет); Grok ACP — адаптер T3 + сторонний обзор, не first-party xAI; event log ~1 сутки, истина — projections; телеметрия → ingest.t3.codes/PostHog, relay → Axiom; 31 914 файлов, 24 124 vendored, 5,7k issues; beta |
| OpenHands SDK (`All-Hands-AI/agent-sdk`) | `848d6d33`, v1.61.0 | MIT | Agent/Conversation loop, Agent Server REST/WS + TS client, `persistence_dir`+`conversation_id`, ACPAgent load/resume/model switch | окна нет (Agent Canvas — отдельный repo); `request_permission` авто-одобряет все ACP-права; Python-сервис; experience снаружи; runtime не проверен |
| Pi (`earendil-works/pi`) | `bda408b3`, v1.5.2 | MIT | расширяемый coding agent, extensions/skills | ACP в дереве нет; прав нет; p2 — прототип, p3 — docs; не host |
| acpx | `0701de4e9e31d39ee652453f240eba81b94f483b` | MIT | ACP session owner/lifecycle, shared sessions, stop/cancel | Node/runtime/store; Fractal-права/опыт/приёмка — сбоку; Windows parity не проверен |
| MAF (`microsoft/agent-framework`) | `python-1.25.0` | MIT | framework model/tool loop/state/delegation | нет окна/ACP-host; владеет loop |
| Google ADK | `v2.14.0` | Apache-2.0 | framework | нет окна/ACP-host; владеет loop |
| Deep Agents | `deepagents-code 0.2.7` | MIT | agent framework; ACP только server для Zed | нет окна/ACP-host |
| Pydantic AI Harness | `4399efac` (archived, переехал в pydantic-ai) | MIT | harness | archived; не отдельный host |

## 2. Память/граф/кэш

| Проект | Пин | Лицензия | Что берём семантически | Граница |
|---|---|---|---|---|
| Graphiti (`getzep/graphiti`) | 0.31.2, `e911422602068a0dc28e72a1961698269e9aefb2` | Apache-2.0 | `EntityEdge.valid_at/invalid_at/expired_at/reference_time`, `episodes[]`, `add_episode(..., reference_time)`, invalidate-not-delete, `remove_episode` держит ребро при другой опоре | нет code graph/bus/прав; `group_id` — партиция, не полномочие; reference server «no authentication, no authorization»; LLM на извлечение/дедуп; telemetry; удаление пересобирает summary |
| Mem0 | 2.2.1 | Apache-2.0 | extraction→ADD/UPDATE/DELETE/NONE, scope `user/agent/run`, expiration | scope — фильтр; удаление без зависимостей; SQLite history `is_deleted=1`; telemetry/внешняя модель |
| LangMem | 0.0.30 | MIT | read/manage раздельно, namespace, prompt optimizer | зашит в LangGraph/LangSmith; нет версий/актуальности/провенанса; effect не измерен |
| Letta/MemGPT | repo переехал | Apache-2.0 | блоки core-memory, консолидация (по докам) | `letta-ai/letta` — заглушка; живой код в `letta-code` (TS); V1-сервер в `archive`; пинить нечего |
| Voyager | `MineDojo/Voyager` | MIT | skill library: исполняемая процедура + описание; retrieval≠execute | Minecraft/GPT-4; нет условий/прав/удаления |
| NVIDIA Auto Ontology | `NVIDIA/auto-ontology` | Apache-2.0 | readiness, `check_answerable`, certify человеком, ответ с SQL/шагами | text-to-SQL над БД; 4 сервиса + NIM; не память о работе |
| RedisVL | 0.31.0 | MIT | semantic/exact cache, distance threshold, TTL, per-entry TTL, drop/clear | `refresh_ttl_on_hit=True` по умолчанию; статус/провенанс не знает |
| Moka | `a616ec19e8d4ed938cafb8c2c88090331d778d5da` | MIT/Apache-2.0 | `get_with` single-flight, TTL/TTI | без персистентности; не знает прав/статуса |
| SQLite FTS5 | — | Public domain | external-content FTS, bm25, delete/rebuild, secure-delete; recursive CTE для рёбер | индекс не истина/не права; WAL — один writer, не сетевая ФС |

## 3. Adaptive work / policy

| Работа | Пин | Лицензия | Что даёт | Граница |
|---|---|---|---|---|
| E3 «Do AI Agents Know When a Task Is Simple» | arXiv 2607.13034; код `eejyin/Do-AI-Agents-Know-…` | **лицензии в repo root нет (404)** | Estimate→Execute→Expand; cost C; ACRR; 121 задач: 100% success, −85% cost, −91% tokens, −92% files; парафразы 85,1→66,9% estimator, success 100%, +8,7% cost | Expand несёт успех; MSE-Bench — симулятор; лицензия неясна; перенос не измерен |
| BATS | arXiv 2511.17006; `google-research/budget-aware-agent`; COLM'26 | не указана | Budget Tracker + budget-aware plan/self-verify/re-plan/hybrid TTS; код | данные gated; Serper/Jina + LLM judge; «not officially supported» |
| SPLIT | arXiv 2610.23255 | — | точная allocation + empirical Bayes; 7 benches/26 models/175 systems, 0,02–0,8 pp | **код не выпущен** |
| GEPA optimize_anything | arXiv 2605.19633; `gepa-ai/gepa` | MIT | поиск text artifact против evaluator; 100–500 evals | цена — evaluator; без него нет петли |
| DSPy GEPA | `stanfordnlp/dspy` | MIT | тот же алгоритм через adapter | не независимое подтверждение |
| ACE | arXiv 2510.04618; `kayba-ai/agentic-context-engine@2a4a23d` | MIT | generator/reflector/curator playbook; Browser-Use 30→100%, 38,8→6,9 steps (n=10) | prompt-level; n=10; не causal |
| HarnessFlow | `HangYu8123/HarnessFlow` | — | coding-workflow pack для codex/claude/copilot | **не harness-search**; снят с кандидатов |

## 4. Native-контроли (официальные docs/код)

- **Claude effort**: per-request low..max, behavioral; low чаще пропускает search/раннюю остановку/проверку. Task budgets: advisory, min 20k, нет `task_budget` в response usage, не поддержаны в Claude Code.
- **Codex**: `features.rollout_budget` (в разработке, off by default; limit + reminder thresholds), `model_reasoning_effort`, `plan_mode_reasoning_effort`, compaction.
- **Grok 1.0.77 (installed docs)**: plan mode — permission/phase (только plan.md), `subagents.max_depth` default 1, `/goal --budget` + adversarial verification.
- **DSH 0.2.2-rc.1 (Service catalog 11.11.2026)**: `goals`, `planMode` (set→committed|queued|cancelled|noop), `compaction`, `tokenMeter`, `subagents.resolveMaxDepth`; effort — в ModelSelection. **Нет service/key для depth/thoroughness/budget.**

## 5. URLs (first-party)

- https://github.com/pingdotgg/t3code
- https://github.com/All-Hands-AI/agent-sdk
- https://github.com/earendil-works/pi
- https://github.com/openclaw/acpx
- https://github.com/microsoft/agent-framework
- https://github.com/google/adk-python
- https://github.com/langchain-ai/deepagents
- https://github.com/pydantic/pydantic-ai
- https://github.com/getzep/graphiti
- https://github.com/mem0ai/mem0
- https://github.com/langchain-ai/langmem
- https://github.com/letta-ai/letta
- https://github.com/MineDojo/Voyager
- https://github.com/NVIDIA/auto-ontology
- https://github.com/redis/redis-vl-python
- https://github.com/moka-rs/moka
- https://www.sqlite.org/fts5.html
- https://github.com/eejyin/Do-AI-Agents-Know-When-a-Task-Is-Simple
- https://github.com/google-research/budget-aware-agent
- https://github.com/gepa-ai/gepa
- https://github.com/kayba-ai/agentic-context-engine

## 6. Что осталось непроверенным

dsh ACP на этом ПК (профиля `acp` нет); first-party подтверждение Grok ACP; Windows-поведение ACP-субпроцессов; лицензии транзитивных зависимостей/vendor; дефолт телеметрии OpenHands; поставка `.repos` в бинарники T3; SPLIT-код; E3 license/generalization (abstract упоминает gpt-4o); BATS source bodies; GEPA/ACE numbers; Codex rollout_budget behavior; Grok/DSH runtime effect; цена собственного task set. Это ограничивает силу внешних рекомендаций, но не отменяет выводов о том, что готового depth-service нет и memory-фреймворки не закрывают Fractal-требования.
