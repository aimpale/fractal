# Domain 4 — native interfaces, routing, conversation, window and observation

Internal engineering study, 10.11.2026. Read-only; no product builds/runs/tests, live providers, Windows, PR/submission checks or GitHub mutations. ACP selection is paused. This document reconstructs meaningful paths and the status of evidence; it is not an architecture approval or implementation assignment.

## 1. What this part of Fractal means

Fractal has a system-facing interface and several human/model-facing entrances. The window is a client of system capabilities, not the whole system and not a second provider runtime. A request can remain a light question with applicable experience; effectful delegated work uses a larger lifecycle. A conversation, a native agent session, an execution attempt, a durable logical task and learned experience have different identities and purposes. Unifying their presentation must preserve those distinctions.

Current authority: `system-study/current-dev` is dev `f902d176530c5b6071ea1c948948e33a171d8f94`, particularly CONTEXT:16–20,35–39,47–55,67–94. U13/U14 require a complete window cycle and continuity from another entrance, with permitted background work surviving window closure and truthful live/progress/result/stale distinctions. CONTEXT:93 already requires native tools/instructions/configuration to be considered and useful native capabilities retained. These requirements do not select an event protocol, one physical database or one controller process. The user’s latest question correctly challenges an analysis that treats Fractal’s own event/log/control layer as absent.

Historical product code is useful primary evidence, not the approved shape of the rewrite. Product scope shown in a prototype does not become mandatory by its visibility. Conversely, missing functionality in one old snapshot cannot erase code/fixtures in another supplied branch.

## 2. Source/version map — essential to avoid false absence

All corpus paths below are relative to `/workspace/scratch/3fa89425bf76/system-study/corpus/`.

| Alias | Source | Status and pin |
|---|---|---|
| C | `CURRENT/fractal-recovery/src/fractalcode/` | Historical FC main code snapshot associated by archive provenance with `a309c7c48700d0bb1cce8b0a46ebafee3f647ffa`; direct byte reading here, no remote Git tree membership newly proven |
| W | `WORKSPACE-HISTORICAL/backup-20261106/window-fractal-window-dev-proto.tar.gz.contents/fractal-window-dev/` | Actual archived step-1/step-2 artifacts, source, patches, fixtures and old logs, not only PLAN. `reports/step-2.md:15–18`: base `cd0773dbc736a244a21848f7f6e3f719684536d8`, step-2 `4948163d50feb42825eae90a5d3ecf01c7af4454`; main remains a309. Reports say independent acceptance pending |
| P | `PERSISTENT-HISTORICAL/fractal-20261106-2122-wipe-protect/archives/fractal-20261106-2122-window-proto.tar.gz.contents/fractal-window-proto/` | `PLAN.md` and `UI-SYNC.md` are intended next construction/transfer rules; not proof all ten steps executed |
| S2 | `WORKSPACE-HISTORICAL/backup-20261106/fractal-chat-events-preview-20261106.tar.gz.contents/slint-static/` | Synthetic compact events-v2 visual prototype; includes compiler, source, tests and historical UI logs. Its production canonical-v2 is explicitly absent |
| S1 | sibling `fractal-chat-events-preview-20261106-v1.tar.gz.contents/slint-static/` | Older visual variant and reference copies of step-1 contract/report; must not call its bigger cards the final compact-v2 design |
| G | `WORKSPACE-HISTORICAL/gb/crates/fc-talk/src/profile/` | Historical API-model harness-profile emulation, explicit in-process runtime with foreign-looking prompts/tools. Removed from C path; not native CLI and not a new recommendation |
| M | Small indexed Moon–Silver source ZIP `understanding/input/fractal-window-Moon-Silver-events-v2-sources.zip` | SHA256 `d317667d1fe4f9850b808d4b7cbdc04e538991f66be061bd7917462c795ae630`; compact source/demo/UI archive. Omits some test scripts present in S2; absence in M is not absence from whole corpus |

Provenance caveat: declared commits and old logs retain their original status. Reading files, a known tree hash in an old report or a computed blob does not establish current installed behavior or independent historical acceptance. Evidence levels used below: **code** = directly traced supplied bytes; **contract** = intended/normative form within that historical source; **fixture/oracle** = synthetic executable specification; **old execution evidence** = supplied log/report; **unknown** = no adequate runtime evidence here.

## 3. Logical interface model and consumers

The provider record carries payment/API route, native family/binding route, model facts and local availability controls. `via` chooses the harness binding; a model ID is scoped by provider. `mode=creator|standard` is a preset selection, not read/write authority. Effort is a provider/model-specific vocabulary with native forwarding semantics. Configuration selected for the next turn is separate from the actual configuration captured at start of an existing turn.

The old system already has three useful planes:

1. **Conversation plane:** `fc talk` takes one JSON request, invokes a native shell, emits normalized events, provides threads/history and writes conversation text.
2. **Execution/coordination plane:** `fc hire`, bus facts, hook/session observations and reflexes have their own lifecycles. A turn is not automatically an effectful job/worktree or an accepted contribution. This domain reads the talk/UI side; full hire/bus/reflex details belong to the coordination study.
3. **Experience plane:** optional `fc-layer` turn begin/end wraps the talk prompt and result. Its tape ID is `fractalcode:talk-<thread>`, distinct from the native session and from a hire tape. Delivered context, meaningful use, successful action and causal benefit are different claims.

Consumers are distinct: window main conversation, Fractopus/AskPop, CLI users, coordination/reflex owners, experience layer, future another supported window/client, and historical audit/check tools. A common facade does not mean all consumers already share one projector or one ownership lifecycle.

## 4. User flow A — choose a route and preserve its identity

### Existing path

`docs/providers.json + <state>/providers.json` → `Registry::merged` → `fc providers list --json` → view `Catalog` → model selection → next request → `request::resolve` → binding chosen by `via`.

- C `fc-providers/src/registry.rs:48–92,189+`: recursive field merge; model arrays merge by id. Missing/corrupt/empty registry is a named failure, not a legitimate empty roster. `catalog.rs:60–113` projects display facts without auth/process/probe secrets. `catalog.rs:150–193` writes the local overlay through the system door, not by editing provider runtime from UI.
- C `docs/providers.json:4–35,36–78,79–112,113–145,146–208` already contains Claude via Claude Code, official DeepSeek via dsh, Ollama cloud via dsh, OpenCode Go via dsh and Grok via Grok. Thus the user's aggregator-through-dsh idea has historical concrete catalog/render support, not merely a new possibility introduced in this discussion. This list is historical metadata, not a fresh external model/catalog attestation.
- C `fc-providers/src/dsh.rs:100–176` renders DSH YAML from the registry: pi-ai routes, native DeepSeek node and default model. `:31–42` preserves the special OpenCode Go catalog route without `api` so the old adapter can supply its session header. `:179–190` writes a state projection idempotently; `:5–7,22–23` says live profile application belongs to the owner. A rendered projection does not prove an installed profile uses it.
- A concrete limit of that route: C `fc-talk/src/bindings/dsh.rs:63–77` unconditionally obtains/injects a DeepSeek key for this binding. Even an aggregator selected via dsh passes that code. This is a static dependency of the inspected old path, not proof that all aggregator routes fail or that current upstream requires the same key. Do not turn catalog/render support into an attested complete live route.
- C `fc-talk/src/request.rs:265–333`: validates provider, via (`dsh|claude-code|grok`), model membership, enabled state, mode and effort. Unknown via is an explicit refusal, with no silent replacement. `:336–382` accepts only non-off forward effort levels from that model. No generic fixed effort enumeration is necessary at the UI boundary.

### Actual achieved step-2 refinement

C main had the same model name under Ollama and OpenCode, while `view/src/prov.rs:164–166` returned first matching name. W fixes this in source; it is incorrect to report that the project never implemented the fix because C lacks it:

- W `repo/view/crates/fc-view/src/prov.rs:15–18,173–215`: opaque JSON `[provider,model]` callback key; exact pair lookup; legacy bare name accepted only when unique; saved slash-separated effort keys only when unambiguous; JSON-pair fallback for slash collisions; selectable guard includes enabled/provider/in_input.
- W `.../src/state.rs:1447–1473,1493–1510,2168–2192,2262–2285`: restore preserves exact pair; invalid/ambiguous remembered choice becomes visible neutral selection, not first fallback; efforts stored by pair; mode saved as window preference. Existing start-derived response captions are preserved while choosing next settings.
- W `fixtures/window-models.json:1–24` contains duplicate `shared`, disabled/hidden/no-effort models and `p/x + y` vs `p + x/y` collision. `state.rs:4140–4420` includes meaningful acceptance scenarios for exact callbacks, restore, removed routes, filtered choices, independent effort, running-caption stability and mode→new-native-session request.
- W `reports/step-2.md:3–11,26–41` and `step2-details.md:43–58` report 105 supported tests, including 16 acceptance tests, 14 contract tests, fixture-only Xvfb, and 22 Windows/live-fc exclusions. These are preserved old execution evidence; no new run here. Native resume remained untested, independent acceptance remained pending, steps3+ were not implemented by that submission.

One further semantic limit: C `Resolved.mode` reaches resume matching/meta/start/index, but `Binding::Plan` (`bindings/mod.rs:40–67`) has no mode field; DSH uses fixed `--profile headless` and its patch writes provider/model/effort, not creator/standard. No mode→native-preset application was found in this traced path. W step2 verifies request/state/caption and boundary changes, and explicitly does not claim native runtime equivalence. A selected mode appearing in a start event is therefore not sufficient evidence that a distinct native preset was applied. Treat intended mode semantics as unresolved if it matters to the chosen scenario, not as a reason to silently remove the feature.

Counterexample resolved by W: two providers with equal model IDs no longer collide in the selection/effort/restore code of this branch. Counterexample still relevant to C: bare model names can select the wrong route. Both facts must coexist with their versions.

## 5. User flow B — send a light question with context through a native shell

Window composer/CLI → one request → validation/route → optional experience block → native execution → normalized events → final text/index/bus fact → observed result.

- C view `state.rs:721–749` builds the request from selection/cwd/right and thread. `:760–814` rejects empty/busy attempts without losing draft; a write to the channel marks local acceptance, not yet native start/completion. `main.rs:146–150` clears input only after accepted send. The old perm=0 path refuses locally; it must not be generalized into the modern product's entire read-only behavior.
- C talk `talk.rs:50–97` reads a line, parses and resolves, obtains a thread; `:114–150` picks the actual launcher/binding and preflight; `:171–220` builds native launch then opens one experience turn. `memory.rs:28–76` queries `fc-layer`, requests applicable place/state context and prefixes returned block to the actual prompt. Missing layer or no block permits normal work; this is an existing lightweight path, without requiring a new hire job.
- C `memory.rs:80–104` closes the experience turn with outcome/note/reply and the talk tape. It sends empty tools/facts and `ask=false`; delivery is optimistically recorded when FC inserts the block. This confirms existing context plumbing but does not prove the selected learning path receives detailed native tool evidence or that a model applied the context.
- C `bindings/mod.rs:109–147` separates program/argv/cwd/env/setup/prompt transport. Input is stdin or a prompt file, not shell-interpolated user content. The native parent/turn attribution marker suppresses duplicate hook accounting. This is already adapter architecture.
- `fc talk` is historically read-oriented. Its flags cap tool rights to reading, even for full, and DSH cannot express none in that old mode (`bindings/mod.rs:69–98`, `dsh.rs:40–49`). This is not the whole future effectful product. `hire` supplies execution place/worktree and has its own return/watch path.

Useful native capabilities and current permissions are both required; retaining the native binary is not equivalent to retaining every native composition feature. In C, Grok deliberately uses native home/config/hooks/MCP (`grok.rs:3–8,80–96`), while Claude's reading talk uses `--restricted`, empty strict MCP and read tools (`claude.rs:39–103`). DSH uses a separate FC-owned DSH home/profile, strips inherited desktop/session variables and adds a per-turn model/effort patch (`dsh.rs:51–94,104–121`). These are concrete different compositions. Need-specific preservation must be evaluated against the chosen path, not assumed from “own shell.”

## 6. User flow C — see what actually happened while native tools run

Native JSON stream → per-binding Mapper → common Mapped values → Emitter → main/Fx clients → view projection.

- C `bindings/mod.rs:153–221` defines `Mapped::Marker/Session/Text/Step/Usage/Finished/Unknown`, Binding/Mapper seams and Sum vs TakeLast usage semantics. `event.rs:75–173` emits schema1 `start/text/step/error/end`, flushes each line, retains reply text and unknown count.
- DSH mapper `dsh.rs:131–293` maps session/status/text/thinking/tool call/result/final/error. DSH step-end usage is summed, final text is not duplicated after deltas. Grok mapper `grok.rs:109–223` maps thought/text/tool call/update/end and session ID, takes final usage; pending/in-progress tool updates are ignored by the schema1 mapper. Claude mapper handles stream-json partial/final text, tool/result, usage and result errors. These are existing translations, not a capability offered to Fractal for the first time by ACP.
- Loss boundary: schema1 `Step` has only kind/name/detail/ok. DSH call-event name is tool name but result-event name is callId (`dsh.rs:180–211`); structured identity/args/state is therefore not consistently preserved as one typed object. Main view `state.rs:942–994` appends text and a separate step collection. The old render prints text separately from tools; a single transcript cannot reliably reconstruct text→tool→text order. This is the reason for planned/fixture-backed schema2, not proof that unified events are absent.
- Unknown native JSON records increment a counter and do not break the stream. Non-JSON launcher noise is ignored by mappers. This is a forward-compatibility behavior with an evidence limit: an unknown record may carry needed semantics; an unknown counter alone does not prove completeness.
- C main `state.rs:1089–1158` records terminal reason/duration and caption, but drops the parsed usage field. `:2958–2969` deliberately sets context unknown/performance empty. Thus historical “UI has no context fill” is honest unknown, while “wire has no usage” would be false.

Native instructions/skills/toolsets extend beyond the normalized display vocabulary. The canonical UI can show a subset without disabling useful native capabilities; it must retain sufficient native IDs and facts for continuation, rights and chosen learning/verification consumers. The minimum common tool set is not automatically the maximum allowed capability of every shell.

## 7. User flow D — stop, fail, switch native session, continue

Stop is a control request with a subsequent outcome, not an immediate successful rollback. Native process exit, logical task pause and external effect reversal are separate.

- C view `talk.rs:482–530` writes `{"op":"stop"}`, allows a grace period, then can kill the process tree. `Talk::drop:547–552` kills a still-running conversation child on window destruction. C talk has its own bounded child/control loop (`talk.rs:699–855`) and Windows-owned process tree. Thus this **direct conversation child path** is UI-owned. It does not satisfy U13 background independence as written. Other hire/reflex background owners must be assessed separately; do not claim the whole legacy system lacks background execution.
- C talk `talk.rs:358–385,471–505` distinguishes refused-before-start (error+end rc2), stopped, timeout, completed and failed. Normal completion comes from mapped native Finished, not merely rc0. An empty successful exit does not trigger paid retry.
- C `talk.rs:100–112` reuses native session only for same provider/mode/cwd and a known session; :317–347 allows one retry without resume after a nonzero attempt with no marker/text/completion/stop/timeout. Such absence of emitted evidence does not establish absence of external effect for a future writing path.
- C `store.rs:139–175` has one current session slot; provider/model/cwd are overwritten on finishing even when no new session exists, but session is overwritten only when Some. Trace: DSH session d1 → failed Grok turn without new session → meta says Grok but keeps d1 → next matching Grok turn may request resume d1. This is a conditional static counterexample, not a newly reproduced runtime incident. W step2 selection fixes do not repair this store behavior.
- C history is text for people, not automatic native context transfer. Changing harness starts another native session and old thread content is not automatically an adequate handoff of goal, rights, accepted/unknown effects. Modern CONTEXT:67–82 explicitly retains one logical task/history across supported entrances with adequate state; native resume is one optional way.

## 8. User flow E — reopen history without repeating actions

There are three separate histories: (1) all conversation catalog, (2) open window tabs, (3) event/text history inside a conversation. Native session storage is a fourth related resource in the native shell's own home. The UI must not erase or re-execute one to implement another.

### C schema1 implementation

- `store.rs:17–57,89–175` stores meta(title/provider/model/session/cwd/turns), new conversation and atomic meta update; `:179–212` writes index and end-of-turn role/text journal; `:215–280` reconstructs text history; `:293–387` supplies threads/history/new. It is a durable conversation text mechanism, not a full append event log.
- View `state.rs:1161–1318` wires +/select/threads/new/history. Active stream is protected against late history replacing it. A failed history request leaves loaded=true and prevents retry in this C path. Open tabs are conflated with thread list; state persistence lacks per-tab draft/open/active state. This is a scoped repair/design debt, not evidence no history feature exists.
- JournalView/Find/Row exist, but old live data comes from `surf::journal/jcard`; j-save only changes a flag and says “saved.” The separate CLI `fc journal export` is a real different path from feed/CURRENT to markdown (old registry JI-09); avoid conflating the UI placeholder with it.

### P/W schema2 target and executable examples

P `PLAN.md:27–47,103–115,145–158` and W contract delta define Conversation→Turn→Message→ordered Parts. Eleven canonical events: message.add, turn.start, part.add/delta/update/end, usage.snapshot, context.snapshot, turn.error/end, log.notice. IDs and sequence preserve ownership/order; native call_id is factual, not guessed by tool name. Snapshot at start cannot be rewritten by future selection. Tool completed/failed/cancelled/incomplete remain independent of turn completion.

Crucial status correction: P alone is proposal; **W step1 actually created the contract delta and fixtures/oracle**. W `repo/contracts/fixtures/talk/README.md:7–28,40–67` distinguishes native synthetic streams, legacy expected facts, canonical goldens and offline oracle. `test_contract.py:36–146` validates two golden scenarios; :149–259 includes duplicates/conflicts/thread/seq, two same-name tools with reversed result arrival, terminal states, refusal without native start and usage/context separation. The static oracle does not normalize real native streams, persist a log or exercise production view. W `reports/step1-regression-step2-final.log:1–19` records 14 tests OK; this is old evidence, not execution performed here.

W adds symmetric synthetic Grok success/error streams. README:59–65 explicitly notes new Grok fixtures are not yet connected to old Rust inline-Grok tests; production normalization is step5, storage/replay/secret chunk-boundary work step6. This prevents both false demotion (“there were no fixtures”) and false promotion (“producer/replay already worked”).

P `PLAN.md:153–178,227–245,255–278` designs one append events.jsonl per thread, append+flush before live emission, same projector for replay, seq/event-id dedup, visible torn-tail/I/O failures and interruption recovery. Legacy role/text remains readable without inventing missing tools. UI saves only its open tabs/drafts/selection. Session rename/archive/restore preserve full conversation directory and native session storage is untouched; reopen does not invoke the model. Those are useful preserved intentions, not implemented production operations in the inspected sources. A small two-golden oracle is not complete JSON schema validation or a multi-turn concurrency/storage implementation.

## 9. User flow F — observe permitted work without inventing activity

System source → background read loader → typed data → compact observation surface; observation is a consumer, not permission to execute work.

- C `view/src/load.rs:61–150` independently fetches provider list/version/health, graph status, bus sessions, state.view and talk threads; failures are source-specific. `:154–215` runs off the rendering thread. Health is read from the system book, not a model probe on each frame. Timestamp/unknowns are meaningful inputs.
- C `state.rs:1618–1660` uses explicit count or actual rows, unavailable=unknown, not zero; `:1759–1782` maps actual bus sessions to background rows. It does not know full current action/time and must not invent them. `:1818–1834` picks mascot state from error/wait/session count/Fx/typing, not a proof of task advancement.
- Limits: the window registers itself as dsh session via hook, and procs does not exclude itself. Existence of a waiting session can therefore look like work. C `load.rs:194–199` refreshes catalog/version every60s even though comments promise startup+retry only. C `state.rs:1587–1601` synthesizes “what they are doing” entries from stub::POOL; later surfaces include static edits/results/music/weather/etc. These fail truthful observation where shown as current facts; preserved old audit already distinguished them. A fake activity log does not invalidate the genuinely sourced wait/fault/session/status doors.
- Current U14 requires live process vs meaningful progress vs accepted result, plus stale visibility. Neither per-tool card nor OS liveness alone meets that requirement. A current observation needs source/at/scope; absence should remain unknown. A completed UI turn is not a semantic acceptance of a task result.

## 10. Window/design and interaction model — preserve meaning without reviving every panel

P `UI-SYNC.md:7–12,18–34,51–58` separates main/step2 logic, approved Moon Silver base and compact events-v2. Visual source pins: base `0eb1a6f`, compact `bff19c1`; approved exe hash declared `9822c12a6fe07a446c5de46db7d3c99c7c697a8e7a3995ac2760aedfe26ed92b`. Events-v2 user acceptance is explicitly not established. The old prototype includes panels/rails that the subsequent minimal-window plan explicitly chose not to mount. Preserve visual language and approved mascot resources rather than copying an entire demo or old Purple Sea UI.

P `PLAN.md:11,17,59` deliberately excluded ACP from that historical window proposal. That is a real historical architectural decision and provenance, not a timeless prohibition on the user's current reopened comparison. Current construction must account for its rationale and artifacts while respecting newer user direction. Similarly G emulated native-looking prompts in a shared runtime; C `talk.rs:443–445` explicitly says the old static profile table was removed. “Native profile” in G and “native CLI” in C are different meanings, not interchangeable names.

Intended small window: top tabs → one ordered feed → existing multiline composer/menu/stop and compact native-selection/status zone. Useful interactions already exist: draft preservation; Enter/Shift+Enter; actual channel-based new/history; own turn caption; stop and typed failure; per-pair model controls in W. Reuse these, with keyboard/focus, long text/model/path and narrow/light/dark/reduced-motion cases. Decorative × is not safe close; exact session context is not summed usage; mode is not authority; retry restores editable prompt and requires a new deliberate submit.

S2/M are concrete **visual engineering achievements**: 33 synthetic cards, six tool states, stable synthetic call IDs; compiler groups only adjacent tools without name sorting; compact rows reveal args/result via click/Space/Enter and keep two reads distinct. `demo/compile_events.py:6–25,32–49`, `ui/event-feed.slint:118–158,303–326`, `src/main.rs:184–230`. UI actions permission/ask/queue/retry have local demo callbacks only (`main.rs:38–40`), explicitly no provider/backend. Images events-1/events-3 from M were visually inspected here; they show the intended compact semantic feed inside a larger synthetic shell, not live production integration.

Full S2 contains `tests/test_compact_events.py:15–25` verifying grouping/identity/state and source-level compact/diff/keyboard checks; `test_ui_events.py:1–16` launches a synthetic Slint self-test under isolated Xvfb for software/femtovg. `shots/events-v2-ui-software.log:1–6` supplies historic success evidence for disclosure and draft/no-submission checks. M omitted some of these scripts; do not generalize that omission. README:3,16 explicitly says production canonical-v2 normalization is not implemented. No tests or rendering were rerun here, and historical Windows preview build does not prove Windows runtime.

P `UI-SYNC.md:25–34,53–58` identifies what not to carry from demo: EventSamples wire as canonical model, global expanded-call as backend identity, invented percentages/usage/reasoning fallback/diff counters, single-line composer, fake tabs, second Observatory/music/player and permission/queue/subagent as unsolicited scope. Visual interaction work is valuable without implying every shown action belongs to first implementation.

## 11. Important contradictions, omissions and counters that a correct model must retain

| Misleading simplification | Corrected understanding / source |
|---|---|
| “Fractal needs ACP to get unified events/context.” | C already has mappers/Emitter and optional layer context. W schema2 has independent canonical semantics and fixtures. ACP can only be evaluated as another lower binding, with actual marginal benefit; selection paused |
| “Own chatlog was only discussed.” | C text journal/history implemented; W step1 contracts + canonical fixtures/oracle created; full production append event-log/replay remains future. Three different accomplishment levels |
| “Pair-key improvement wasn't implemented because old main lacks object.” | W contains actual step2 source + fixtures + patch/log evidence. Older audit's missing object was evidence limit of that snapshot. Independent acceptance/current production use remain unknown |
| “Prototype proves integrated events2 production.” | M/S2 explicitly synthetic; production canonical normalizer absent; local permission/retry actions do not invoke agents |
| “Native binary means same instructions/skills/MCP.” | C Grok native home retained, Claude restricted/empty MCP, DSH FC-owned home/headless patch. Compare actual composition against needed native capabilities |
| “Provider/model/harness are already one dimension.” | Catalog and W pair-addressing explicitly separate them; G profile emulation is another historical route removed from C, not an invisible native shell |
| “Window has no real functions because many panels are mocks.” | Existing send/stream/stop/history/catalog and sourced wait/faults are real code paths; visible placeholder panels must be scoped and corrected separately |
| “Background work either fully exists or is absent.” | Talk child dies with this old UI owner; hire/reflex background may have another owner. U13 requires continuity of the same logical task/accepted background across entrances, which needs a full path assessment |
| “Schema2 golden validity proves runtime fidelity.” | Oracle only two synthetic canonical scenarios; legacy/native mapping, storage errors, multi-turn/concurrent replay and installed native behavior not proven |
| “Closing/reopening/archiving/resuming are one operation.” | P separates open tabs, persistent conversation, native session, archive and fresh deliberate turn; future operations should preserve that semantic distinction |

The former active architecture review focused on transport/session/wake defects and underweighted existing chatlog/fixtures and implemented step2. These omissions can materially bias apparent implementation cost and the recommendation. Correcting them does not imply restoring all legacy code or accepting all historical plans.

## 12. Retain/defer with owner and return condition

| Intention | Owner | Return condition / exact consequence |
|---|---|---|
| Preserve canonical ordered parts and exact native call/result identity, including unknown relation | Architect contract owner; later implementation by dsh | Before recommending any new binding or log format; compare native facts → common event → replay/UI/learning consumers, reuse W goldens as useful evidence |
| Preserve per-provider/model identity, independent efforts, neutral invalid restore and start-derived captions | Architect; later dsh | When implementing route selection; W source/fixtures are reference, not a mandate to port old Slint or revive old catalog models |
| Recover actual approval/provenance if proposing reuse of step1/2/visual artifacts | Architect | Only if independent acceptance matters to adoption; source status remains reported/fixture-backed in the meantime, no need to ask user to reapprove supported overall goal |
| Full append log/replay, thread catalog/open tabs/native session distinction, truthful stale/unknown | Architect; dsh after approved bounded design | When persistence/second entrance is promised; test recovery and meaning at consumer boundary rather than count files/events |
| Preserve useful native instructions/skills/MCP/tools/profile/auth behavior | Architect enumerates need; local dsh tests relevant version/profile later | Before claiming two interchangeable native shell routes; neither “CLI” nor “ACP” proves equivalence, no current DSH-06 expansion |
| Functional window U13 and observation U14 | Architect and UI implementation owner, not separate permanent model | When first result claims full window cycle/background continuation; a CLI or synthetic demo covers only a named subset |
| Presentation Moon Silver, approved mascot, compact accessible feed | Architect/user for substantial design changes; dsh for implementation | At actual UI construction/review, use correct source pins + synthetic interaction cases; don't restore every rail/widget or regenerate approved assets |
| Extra gallery actions (permission widgets, queue, steering, subagents, rich attachments/diff/terminal/music/browser) | Architect/user for meaningful scope | Only when needed by an agreed user scenario; synthetic presence does not approve them. Native tool capability can remain available without a mandatory new UI widget |
| Old emulated harness profiles G | Architect | Only if later evaluating API-only execution and a native shell route is insufficient; removed state preserved, no automatic resurrection |

Next permissible use of this study: assemble the complete system model with the other domains, expose unresolved contradictions and validate that model against concrete user flows. Do not finalize a transport recommendation from this domain alone. The user does not need to resubmit all old context to fix a failure to use indexed available primary sources.
