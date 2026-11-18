#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
//! Fractal · Moon Silver — Windows GUI static (candidate for user trial).
//! Real: window (min/max/restore/close/drag/resize), layout, tabs, drafts,
//! rails, popups, theme, persistence of collection/queue/materials/settings.
//! Demo (simulated): CLI turns, sub-agents, memory, media playback, web page.
mod data;
mod mascot;
mod state;
mod store;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, collections::BTreeMap, path::PathBuf, rc::Rc, time::{Duration, Instant}};
slint::include_modules!();

fn ss(s: &str) -> SharedString { s.into() }
fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> { ModelRc::from(Rc::new(VecModel::from(v))) }

#[derive(Clone)]
struct Tween { start: f32, end: f32, began: Instant, seconds: f32 }
impl Tween {
    fn new(v: f32, seconds: f32) -> Self { Self { start: v, end: v, began: Instant::now(), seconds } }
    fn value(&self) -> f32 { self.start + (self.end - self.start) * state::smooth(self.began.elapsed().as_secs_f32() / self.seconds) }
    fn to(&mut self, v: f32) { if (self.end - v).abs() > f32::EPSILON { self.start = self.value(); self.end = v; self.began = Instant::now(); } }
}

#[derive(Clone, PartialEq)]
enum Kind { Chat, Web }

#[derive(Clone)]
struct Tab {
    id: i32, kind: Kind, provider: String, title: String, project: String,
    model: String, effort: String, feed: Vec<FeedItem>, draft: String,
    mode: String, live: String, attachments: Vec<(String, String)>, context: f32, epoch: u32,
    terminal_of: String,
    split: bool,
    site: String, // r4: web content: "demo" | "xai"
}

struct Work { id: String, title: String, provider: String, state: String, mode: String, continuable: bool, msgs: Vec<SideMsg> }

struct App {
    tabs: Vec<Tab>, closed: Vec<Tab>, active: usize, next_id: i32, companion: i32,
    active_models: BTreeMap<String, Vec<String>>,
    collection: Vec<String>, queue: Vec<String>, now: Option<String>, playing: bool, pos: f32,
    materials: Vec<(String, String, String)>, works: Vec<Work>, side: Option<String>,
    assistant: String, assistant_msgs: Vec<SideMsg>, memory_on: bool, memory_source: bool, memory_shown: bool,
    selection: String, sel_target: i32, web_note: String,
    web_default: Option<bool>, web_ratio: f32,
    aggs: Vec<String>, agg_filter: String,
    toast_gen: u32, confirm: Option<(String, i32)>, store: store::Store, seq: u32,
}

fn item(kind: &str, title: &str, body: &str) -> FeedItem {
    FeedItem { kind: ss(kind), title: ss(title), body: ss(body), meta: ss(""), open: false, lines: model(vec![]), action: ss(""), link: ss(""), adds: 0, dels: 0 }
}
fn with_meta(mut f: FeedItem, meta: &str) -> FeedItem { f.meta = ss(meta); f }
// r4: unified-diff rows with old/new line numbers and +/- counters on the item.
fn set_diff(d: &mut FeedItem, rows: &[(&str, &str)], old0: i32, new0: i32) {
    let (mut o, mut n) = (old0, new0);
    let v: Vec<DiffRow> = rows.iter().map(|(s, t)| {
        let (lo, ln) = match *s { "-" => { o += 1; (o - 1, 0) } "+" => { n += 1; (0, n - 1) } _ => { o += 1; n += 1; (o - 1, n - 1) } };
        DiffRow { sign: ss(s), text: ss(t), old: lo, new: ln }
    }).collect();
    d.adds = rows.iter().filter(|(s, _)| *s == "+").count() as i32;
    d.dels = rows.iter().filter(|(s, _)| *s == "-").count() as i32;
    d.lines = model(v);
}

fn now_hm() -> String {
    // Local wall clock is not needed for a demo; keep stable labels for screenshots.
    "сейчас".to_string()
}

fn demo_feed_codex() -> Vec<FeedItem> {
    let mut d = item("diff", "view / palette.slint", "");
    d.meta = ss("diff"); d.action = ss("Открыть diff полностью"); d.link = ss("palette");
    set_diff(&mut d, &[("-", "background: #100C09;"), ("-", "foreground: #F5E8D4;"), ("+", "background: #E6EAF0;"), ("+", "foreground: #1A2030;")], 3, 3);
    let mut dg = item("delegation", "DeepSeek (официальный)", "Проверка контраста · выполняется");
    dg.meta = ss("выполняется"); dg.action = ss("открыть сессию"); dg.link = ss("w1");
    let mut dg2 = item("delegation", "Codex", "Сводка палитры · готово");
    dg2.meta = ss("готово"); dg2.action = ss("открыть сессию"); dg2.link = ss("w2");
    let mut pr = item("process", "процесс · 2 шага", "1. Прочитал view/palette.slint и composer.slint.\n2. Сверил контраст текста с фоном #E6EAF0 (≈ 11:1).");
    pr.open = false;
    vec![
        with_meta(item("user", "", "Светлая тема, заметное зерно и спокойное море. Сохрани воздух и читаемость."), "вы · 08:34"),
        with_meta(item("turn-head", "CODEX", ""), "gpt-5.1-codex · высокое · 08:35"),
        pr,
        item("analysis", "", "Фон и текст сейчас из разных палитр; оставлю серебряный фон и тёмный текст, море не трогаю."),
        item("answer", "", "Оставил воздух. Зерно дышит, море остаётся у нижнего края. Серебряный фон и тёмный текст собраны в одну спокойную поверхность."),
        item("tool", "codex:", "правка view/palette.slint"),
        d,
        item("answer", "", "Проверку контраста передал в фоновую сессию DeepSeek — её можно открыть справа, основной черновик не трогаю."),
        dg, dg2,
    ]
}
fn demo_feed_grok() -> Vec<FeedItem> {
    vec![
        with_meta(item("user", "", "Собери короткий отчёт по промахам кэша за неделю."), "вы · 08:14"),
        with_meta(item("turn-head", "GROK", ""), "grok-4 · среднее · 08:15"),
        item("process", "процесс · 1 шаг", "Прочитал metrics/cache-*.log за 7 дней."),
        item("tool", "grok:", "чтение metrics/cache-*.log"),
        item("answer", "", "Промахов больше всего в понедельник утром — прогрев после выходных. Таблица по дням — ниже в отчёте."),
    ]
}

fn new_tab(id: i32, kind: Kind, provider: &str, title: &str, project: &str, feed: Vec<FeedItem>) -> Tab {
    let p = data::provider(provider);
    Tab { id, kind, provider: provider.into(), title: title.into(), project: project.into(), model: p.models[0].into(),
        effort: p.default_effort.into(), feed, draft: String::new(), mode: "idle".into(), live: String::new(),
        attachments: vec![], context: 38.0, epoch: 0, terminal_of: String::new(), split: false, site: "demo".into() }
}

impl App {
    fn chat_index(&self) -> Option<usize> {
        let a = &self.tabs[self.active];
        if a.kind == Kind::Chat { return Some(self.active); }
        self.tabs.iter().position(|t| t.id == self.companion && t.kind == Kind::Chat)
            .or_else(|| self.tabs.iter().position(|t| t.kind == Kind::Chat))
    }
    fn tab_by_id(&mut self, id: i32) -> Option<&mut Tab> { self.tabs.iter_mut().find(|t| t.id == id) }
    fn models_for(&self, pid: &str) -> Vec<String> {
        let p = data::provider(pid);
        let act = self.active_models.get(pid).cloned().unwrap_or_else(|| p.models.iter().map(|s| s.to_string()).collect());
        p.models.iter().filter(|m| act.iter().any(|a| a == *m)).map(|s| s.to_string()).collect()
    }
    fn track(&self, id: &str) -> Option<&'static data::DemoTrack> { data::TRACKS.iter().find(|t| t.id == id) }
}

type Shared = Rc<RefCell<App>>;

// ---------- sync: Rust state -> Slint globals ---------------------------------
fn sync_tabs(ui: &AppWindow, app: &App) {
    let sh = ui.global::<Shell>();
    sh.set_tabs(model(app.tabs.iter().map(|t| {
        let p = data::provider(&t.provider);
        TabInfo { id: t.id, kind: ss(if t.kind == Kind::Chat { "chat" } else { "web" }),
            provider: ss(if t.kind == Kind::Chat { p.label } else { "веб" }), title: ss(&t.title),
            note: ss(if t.mode == "terminal" { " · терминал" } else { "" }) }
    }).collect()));
    sh.set_active(app.active as i32);
    sh.set_active_kind(ss(if app.tabs[app.active].kind == Kind::Chat { "chat" } else { "web" }));
}

fn journal_rows(app: &App, nav: bool) -> Vec<NavItem> {
    let mut groups: BTreeMap<String, Vec<NavItem>> = BTreeMap::new();
    let active_chat = app.chat_index().map(|i| app.tabs[i].id).unwrap_or(-1);
    for (t, open) in app.tabs.iter().map(|t| (t, true)).chain(app.closed.iter().map(|t| (t, false))) {
        if t.kind != Kind::Chat { continue; }
        let p = data::provider(&t.provider);
        let detail = if nav { format!("{} · {}", p.label, if open { if t.mode == "running" { "идёт ход" } else { "открыта" } } else { "в журнале" }) }
            else { format!("{} · {} · {}", p.label, t.model, if t.project.is_empty() { "без проекта" } else { &t.project }) };
        groups.entry(if t.project.is_empty() { "БЕЗ ПРОЕКТА".into() } else { t.project.to_uppercase() }).or_default().push(NavItem {
            id: ss(&t.id.to_string()), title: ss(&t.title), detail: ss(&detail), kind: ss("session"),
            active: open && t.id == active_chat && nav, state: ss(if open { if t.mode == "running" && nav { "running" } else { "open" } } else { "closed" }) });
    }
    let mut out = vec![];
    // Chat without a project is a first-class entry: listed first.
    let mut keys: Vec<String> = groups.keys().cloned().collect();
    keys.sort_by_key(|k| if k == "БЕЗ ПРОЕКТА" { 0 } else { 1 });
    for k in keys { out.push(NavItem { id: ss(""), title: ss(&k), detail: ss(""), kind: ss("group"), active: false, state: ss("") }); out.extend(groups.remove(&k).unwrap()); }
    out
}

fn sync_nav(ui: &AppWindow, app: &App) {
    ui.global::<Shell>().set_nav(model(journal_rows(app, true)));
    ui.global::<Shell>().set_journal(model(journal_rows(app, false)));
}

fn sync_chat(ui: &AppWindow, app: &App, set_draft: bool) {
    let cs = ui.global::<ChatState>();
    let Some(ci) = app.chat_index() else { return };
    let t = &app.tabs[ci];
    let p = data::provider(&t.provider);
    cs.set_feed(model(t.feed.clone()));
    cs.set_empty(t.feed.is_empty());
    cs.set_title(ss(&t.title));
    cs.set_subtitle(ss(&if t.project.is_empty() { format!("Без проекта · {} через {}", p.label, p.harness) } else { format!("Проект {} · {} через {}", t.project, p.label, p.harness) }));
    cs.set_provider_id(ss(p.id)); cs.set_provider_label(ss(p.label));
    cs.set_model_label(ss(&t.model));
    cs.set_effort_label(ss(if p.efforts.is_empty() { "усилие —" } else { &t.effort }));
    cs.set_mode(ss(&t.mode));
    cs.set_payer(ss(p.payer));
    let busy = t.mode == "running" || t.mode == "stopping";
    cs.set_provider_reason(ss(if busy { "Идёт основной ход — дождитесь окончания или нажмите «Стоп». Фоновые задачи смену не блокируют." } else { "" }));
    cs.set_status_label(ss(if t.mode == "terminal" { "Терминал" } else { p.label }));
    cs.set_status_live(ss(&match t.mode.as_str() {
        "running" | "stopping" => t.live.clone(),
        "terminal" => format!("та же родная сессия {} продолжается в терминале, без обработки Fractal. Ввод этой вкладки заблокирован; исполнителя можно сменить.", p.label),
        _ => if t.feed.is_empty() { "готов · проект не выбран".into() } else { "готов к следующей задаче".into() },
    }));
    cs.set_attachments(model(t.attachments.iter().map(|(id, title)| Choice { id: ss(id), title: ss(title), detail: ss(""), enabled: true }).collect()));
    cs.set_providers(model(data::PROVIDERS.iter().map(|q| Choice { id: ss(q.id), title: ss(&format!("{}", q.label)),
        detail: ss(&format!("{}{}", q.detail, if q.payer.is_empty() { String::new() } else { format!(" · {}", q.payer) })), enabled: true }).collect()));
    cs.set_models(model(app.models_for(p.id).iter().map(|m| Choice { id: ss(m), title: ss(m), detail: ss(""), enabled: true }).collect()));
    cs.set_efforts(model(p.efforts.iter().map(|e| Choice { id: ss(e), title: ss(e), detail: ss(""), enabled: true }).collect()));
    let can = !busy && t.mode != "terminal";
    cs.set_context_items(model(vec![
        Choice { id: ss("compact"), title: ss("Сжать контекст (/compact)"), detail: ss("CLI сожмёт историю в изложение. Лента остаётся."), enabled: can },
        Choice { id: ss("clear"), title: ss("Очистить контекст (/clear)…"), detail: ss(if p.has_clear { "Контекст CLI начнётся заново в этой вкладке. Спросит подтверждение. Сессия не удаляется." } else { "В dsh родной очистки нет — начните новую беседу (Ctrl+T)." }), enabled: can && p.has_clear },
    ]));
    cs.set_slash_source(ss(p.harness));
    if set_draft { ui.invoke_set_draft(ss(&t.draft)); cs.set_slash_open(false); }
}

fn sync_media(ui: &AppWindow, app: &App) {
    let ms = ui.global::<MediaState>();
    let mk = |id: &String| app.track(id).map(|t| Track { id: ss(t.id), title: ss(t.title), artist: ss(t.artist), length: ss(&data::fmt_secs(t.secs)), source: ss(t.source),
        saved: app.collection.contains(id), queued: app.queue.contains(id), playing: app.now.as_deref() == Some(t.id) });
    ms.set_queue(model(app.queue.iter().filter_map(mk).collect()));
    ms.set_collection(model(app.collection.iter().filter_map(mk).collect()));
    ms.set_has_now(app.now.is_some()); ms.set_playing(app.playing);
    if let Some(t) = app.now.as_ref().and_then(|id| app.track(id)) {
        ms.set_now_title(ss(t.title)); ms.set_now_artist(ss(t.artist)); ms.set_now_source(ss(t.source));
        ms.set_progress((app.pos / t.secs as f32).clamp(0.0, 1.0));
    }
    let ws = ui.global::<WebState>();
    ws.set_tracks(model(data::TRACKS.iter().map(|t| Track { id: ss(t.id), title: ss(t.title), artist: ss(t.artist), length: ss(&data::fmt_secs(t.secs)), source: ss(t.source),
        saved: app.collection.iter().any(|c| c == t.id), queued: app.queue.iter().any(|c| c == t.id), playing: app.now.as_deref() == Some(t.id) }).collect()));
}

fn sync_side(ui: &AppWindow, app: &App) {
    let sd = ui.global::<SideState>();
    sd.set_works(model(app.works.iter().map(|w| WorkItem { id: ss(&w.id), title: ss(&w.title), provider: ss(&w.provider), state: ss(&w.state),
        mode: ss(if w.continuable { "продолжаемая" } else { "одноразовая" }) }).collect()));
    sd.set_materials(model(app.materials.iter().map(|(id, ex, src)| Material { id: ss(id), excerpt: ss(ex), source: ss(src), note: ss("") }).collect()));
    sd.set_assistant(model(app.assistant_msgs.clone()));
    ui.global::<Shell>().set_assistant_label(ss(&app.assistant));
    if let Some(w) = app.side.as_ref().and_then(|id| app.works.iter().find(|w| &w.id == id)) {
        sd.set_open(true);
        sd.set_title(ss(&w.title));
        sd.set_meta(ss(&format!("{} · {} · субагент основной беседы", w.provider, w.state)));
        sd.set_mode_label(ss(if w.continuable { "продолжаемая сессия · можно писать" } else { "одноразовая задача" }));
        sd.set_input_enabled(w.continuable);
        sd.set_input_reason(ss(if w.continuable { "" } else { "Одноразовая задача: результат получен, продолжение этой сессией не поддерживается. Задайте вопрос в основной беседе." }));
        sd.set_msgs(model(w.msgs.clone()));
    } else { sd.set_open(false); }
}

fn sync_web(ui: &AppWindow, app: &App) {
    let ws = ui.global::<WebState>();
    let at = &app.tabs[app.active];
    if at.kind == Kind::Web { ws.set_split(at.split); } else { ws.set_split(false); }
    if at.kind == Kind::Web {
        ws.set_site(ss(&at.site));
        ws.set_url(ss(if at.site == "xai" { "https://x.ai" } else { data::WEB_URL }));
    }
    ws.set_ask(app.web_default.is_none());
    ws.set_ratio(app.web_ratio);
    ws.set_selection(ss(&app.selection));
    ws.set_note(ss(&app.web_note));
    let chats: Vec<&Tab> = app.tabs.iter().filter(|t| t.kind == Kind::Chat).collect();
    let target = chats.iter().find(|t| t.id == app.sel_target).or(chats.first());
    ws.set_target_label(ss(&target.map(|t| format!("{}: {}", data::provider(&t.provider).label, t.title)).unwrap_or_else(|| "нет сессии".into())));
    ws.set_targets(model(chats.iter().map(|t| Choice { id: ss(&t.id.to_string()), title: ss(&format!("{}: {}", data::provider(&t.provider).label, t.title)),
        detail: ss(if t.draft.is_empty() { "черновик пуст" } else { "черновик сохранится" }), enabled: true }).collect()));
}

fn settings_rows(app: &App, dark: bool, motion: bool) -> Vec<SettingRow> {
    let sec = |g: &str| if g.starts_with("ВИД") { "view" } else if g.starts_with("АССИСТЕНТ") { "assistant" } else if g.starts_with("ПАМЯТЬ") { "memory" } else { "diag" };
    let row = |id: &str, g: &str, t: &str, d: &str, on: bool| SettingRow { id: ss(id), section: ss(sec(g)), group: ss(g), title: ss(t), detail: ss(d), on, enabled: true };
    let mut v = vec![
        row("dark", "ВИД", "Тёмная тема", "Ctrl+I. Цвета diff и предупреждений сохраняют смысл.", dark),
        row("motion", "ВИД", "Движение: зерно, море и маскот", "Ctrl+M. При выключении всё замирает, текст не меняется.", motion),
    ];
    for (id, t) in [("Grok", "Ассистент: Grok"), ("DeepSeek", "Ассистент: DeepSeek"), ("нет", "Без ассистента (сессии, браузер и медиа работают)")] {
        v.push(row(&format!("assistant:{}", id), "АССИСТЕНТ · НЕЗАВИСИМ ОТ ИСПОЛНИТЕЛЯ ВКЛАДКИ", t, "@button", app.assistant == id));
    }
    v.push(row("memory-on", "ПАМЯТЬ", "Память работает в фоне", "Fractal сам учитывает относящееся. Ничего обрабатывать вручную не нужно.", app.memory_on));
    v.push(row("memory-source", "ПАМЯТЬ", "Показывать источник подсказки у ответа", "Тихая строка под ответом, когда в нём использовано запомненное.", app.memory_source));
    v.push(row("memory-show", "ПАМЯТЬ", if app.memory_shown { "Скрыть, что учтено в этой беседе" } else { "Что учтено в этой беседе" }, "@button", false));
    if app.memory_shown {
        v.push(row("memory-detail", "ПАМЯТЬ", "Учтено (демо)", "• Личное: отвечать по-русски, коротко, факт отдельно от гипотезы.\n• Проект Fractal: перед миграцией схемы — проверка на копии базы.\n• Эта беседа: палитра Moon Silver, море только внизу.", false));
    }
    let g = "ДИАГНОСТИКА · ДЕМО-СОСТОЯНИЯ ДЛЯ ПРОВЕРКИ МАКЕТА";
    for (id, t) in [("demo:running", "Показать идущий ход"), ("demo:terminal", "Аварийный терминал"), ("demo:memory-fault", "Сбой памяти (уведомление)"),
                    ("demo:long", "Длинные имена, пути и код"), ("demo:empty", "Пустая беседа"), ("demo:reset", "Сбросить демо-беседы")] {
        v.push(row(id, g, t, "@button", false));
    }
    v
}
fn sync_settings(ui: &AppWindow, app: &App) {
    let sh = ui.global::<Shell>();
    sh.set_settings(model(settings_rows(app, sh.get_dark(), sh.get_motion())));
    sync_providers(ui, app);
}

const NATIVES: [&str; 3] = ["codex", "grok", "deepseek"];
const AGGREGATORS: [&str; 2] = ["openrouter", "ollama"];
// Demo sign-in state of the native harnesses (no real accounts are read).
fn native_state(id: &str) -> (&'static str, &'static str) { if id == "deepseek" { ("login", "войти") } else { ("ok", "подключён") } }

// Settings → Providers: natives (no model choice) and aggregators (models chosen inside).
fn sync_providers(ui: &AppWindow, app: &App) {
    let sh = ui.global::<Shell>();
    let prow = |id: &str, detail: String, state: &str, status: String| { let p = data::provider(id);
        ProviderRow { id: ss(id), title: ss(if id == "deepseek" { "DeepSeek (dsh)" } else { p.label }), detail: ss(&detail), state: ss(state), status: ss(&status) } };
    sh.set_natives(model(NATIVES.iter().map(|id| { let (st, tx) = native_state(id); prow(id, data::provider(id).harness.to_string(), st, tx.to_string()) }).collect()));
    sh.set_aggregators(model(app.aggs.iter().map(|id| { let n = app.models_for(id).len();
        prow(id, format!("{} · {}", data::provider(id).harness, if id == "ollama" { "локально" } else { "по ключу" }), "ok", format!("{} в композере", n)) }).collect()));
    sh.set_agg_candidates(model(AGGREGATORS.iter().filter(|id| !app.aggs.iter().any(|a| a == *id)).map(|id| {
        let p = data::provider(id); prow(id, format!("{} моделей · {}", p.models.len(), p.detail), "", String::new()) }).collect()));
    let sub = sh.get_settings_sub().to_string();
    let row = |id: &str, t: &str, d: &str, on: bool, en: bool| SettingRow { id: ss(id), section: ss(""), group: ss(""), title: ss(t), detail: ss(d), on, enabled: en };
    if let Some(id) = sub.strip_prefix("native:") {
        let p = data::provider(id); let (st, tx) = native_state(id);
        sh.set_sub_title(ss(if id == "deepseek" { "DeepSeek (dsh)" } else { p.label })); sh.set_sub_detail(ss(p.detail));
        sh.set_sub_state(ss(st)); sh.set_sub_status(ss(tx));
        sh.set_sub_path(ss(match id { "codex" => "codex", "grok" => "grok", _ => "dsh" }));
        sh.set_sub_payer(ss(""));
        sh.set_sub_rows(model(vec![
            row("r:read", "Читать файлы рабочей папки", "Без вопросов, только внутри выбранной папки.", true, false),
            row("r:write", "Менять файлы", "Всегда с diff в беседе; откат — одной кнопкой.", true, false),
            row("r:run", "Запускать команды", "Каждый раз по подтверждению.", true, false),
            row("r:net", "Выходить в сеть", "Выключено в контракте по умолчанию.", false, false),
            row("r:mem", "Видеть подсказки памяти Fractal", "Только относящиеся к задаче, с источником.", true, false),
        ]));
    } else if let Some(id) = sub.strip_prefix("agg:") {
        let p = data::provider(id); let added = app.aggs.iter().any(|a| a == id);
        sh.set_sub_title(ss(p.label)); sh.set_sub_detail(ss(p.detail));
        sh.set_sub_state(ss(if added { "ok" } else { "" })); sh.set_sub_status(ss(if added { "добавлен" } else { "ещё не добавлен" }));
        sh.set_sub_path(ss(p.harness));
        sh.set_sub_payer(ss(if id == "ollama" { "Никто: модели работают на этом компьютере" } else { "Ваш баланс OpenRouter. Fractal ничего не списывает сам" }));
        let act = app.models_for(id); let f = app.agg_filter.to_lowercase();
        sh.set_sub_rows(model(p.models.iter().filter(|m| f.is_empty() || m.to_lowercase().contains(&f)).map(|m| {
            let (org, name) = m.split_once('/').unwrap_or(("", m));
            row(&format!("model:{}:{}", id, m), name, if org.is_empty() { "локальная" } else { org }, act.iter().any(|a| a == m), true) }).collect()));
    } else { sh.set_sub_rows(model(vec![])); }
}

fn sync_all(ui: &AppWindow, app: &App) {
    sync_tabs(ui, app); sync_nav(ui, app); sync_chat(ui, app, true); sync_media(ui, app); sync_side(ui, app); sync_web(ui, app); sync_settings(ui, app);
}

fn toast(ui: &AppWindow, sh: &Shared, text: &str, action: &str) {
    let g = { let mut a = sh.borrow_mut(); a.toast_gen += 1; a.toast_gen };
    ui.global::<Shell>().set_toast(ss(text)); ui.global::<Shell>().set_toast_action(ss(action));
    let w = ui.as_weak(); let s2 = sh.clone();
    slint::Timer::single_shot(Duration::from_millis(6000), move || {
        if let Some(ui) = w.upgrade() { if s2.borrow().toast_gen == g { ui.global::<Shell>().set_toast(ss("")); ui.global::<Shell>().set_toast_action(ss("")); } }
    });
}

// ---------- persistence ---------------------------------------------------------
fn save(ui: &AppWindow, app: &App) {
    let sh = ui.global::<Shell>();
    let mut s = store::Saved::default();
    s.kv.insert("dark".into(), sh.get_dark().to_string());
    s.kv.insert("motion".into(), sh.get_motion().to_string());
    s.kv.insert("left".into(), sh.get_left_mode().to_string());
    s.kv.insert("right".into(), sh.get_right_mode().to_string());
    s.kv.insert("panel".into(), sh.get_right_panel().to_string());
    s.kv.insert("assistant".into(), app.assistant.clone());
    s.kv.insert("memory_source".into(), app.memory_source.to_string());
    if let Some(d) = app.web_default { s.kv.insert("web_default".into(), (if d { "beside-chat" } else { "page-only" }).into()); }
    s.kv.insert("web_ratio".into(), format!("{:.3}", app.web_ratio));
    s.kv.insert("aggregators".into(), app.aggs.join(","));
    for (p, ms) in &app.active_models { s.kv.insert(format!("models.{}", p), ms.join(",")); }
    for c in &app.collection { s.lists.entry("collection".into()).or_default().push(vec![c.clone()]); }
    for c in &app.queue { s.lists.entry("queue".into()).or_default().push(vec![c.clone()]); }
    for (id, ex, src) in &app.materials { s.lists.entry("material".into()).or_default().push(vec![id.clone(), ex.clone(), src.clone()]); }
    if let Err(e) = app.store.save(&s) { eprintln!("WARN store: {e}"); }
}
fn load(ui: &AppWindow, app: &mut App) {
    let s = app.store.load();
    let sh = ui.global::<Shell>();
    if let Some(v) = s.kv.get("dark") { sh.set_dark(v == "true"); }
    if let Some(v) = s.kv.get("motion") { sh.set_motion(v == "true"); }
    for (k, f) in [("left", 0), ("right", 1)] { if let Some(v) = s.kv.get(k) { if ["expanded", "compact", "hidden"].contains(&v.as_str()) { if f == 0 { sh.set_left_mode(ss(v)) } else { sh.set_right_mode(ss(v)) } } } }
    if let Some(v) = s.kv.get("panel") { sh.set_right_panel(ss(v)); }
    if let Some(v) = s.kv.get("assistant") { app.assistant = v.clone(); }
    if let Some(v) = s.kv.get("memory_source") { app.memory_source = v == "true"; }
    if let Some(v) = s.kv.get("web_default") { app.web_default = Some(v == "beside-chat"); }
    if let Some(v) = s.kv.get("aggregators") { app.aggs = v.split(',').filter(|x| AGGREGATORS.contains(x)).map(String::from).collect(); }
    if let Some(v) = s.kv.get("web_ratio").and_then(|v| v.parse::<f32>().ok()) { app.web_ratio = v.clamp(0.25, 0.8); }
    if let Some(d) = app.web_default { for t in app.tabs.iter_mut().filter(|t| t.kind == Kind::Web) { t.split = d; } }
    for p in data::PROVIDERS { if let Some(v) = s.kv.get(&format!("models.{}", p.id)) { app.active_models.insert(p.id.into(), v.split(',').filter(|x| !x.is_empty()).map(String::from).collect()); } }
    let ids = |n: &str| s.lists.get(n).map(|r| r.iter().filter_map(|x| x.first().cloned()).filter(|id| data::TRACKS.iter().any(|t| t.id == id)).collect()).unwrap_or_default();
    app.collection = ids("collection"); app.queue = ids("queue");
    app.materials = s.lists.get("material").map(|r| r.iter().filter(|x| x.len() >= 3).map(|x| (x[0].clone(), x[1].clone(), x[2].clone())).collect()).unwrap_or_default();
}

// ---------- simulated turns -------------------------------------------------------
fn step(ui: &slint::Weak<AppWindow>, sh: &Shared, tab: i32, epoch: u32, ms: u64, f: impl FnOnce(&mut Tab) + 'static) {
    let w = ui.clone(); let s = sh.clone();
    slint::Timer::single_shot(Duration::from_millis(ms), move || {
        let Some(ui) = w.upgrade() else { return };
        let mut a = s.borrow_mut();
        let Some(t) = a.tab_by_id(tab) else { return };
        if t.epoch != epoch { return; }
        f(t);
        drop(a);
        let a = s.borrow();
        sync_tabs(&ui, &a); sync_nav(&ui, &a); sync_chat(&ui, &a, false); sync_settings(&ui, &a);
        ui.invoke_feed_bottom();
    });
}

fn start_turn(ui: &AppWindow, sh: &Shared, ci: usize, text: &str, long: bool) {
    let (tid, epoch, label, model_name, effort) = {
        let mut a = sh.borrow_mut();
        let memory_source = a.memory_source && a.memory_on;
        let t = &mut a.tabs[ci];
        if !text.is_empty() {
            let mut u = with_meta(item("user", "", text), &format!("вы · {}", now_hm()));
            if !t.attachments.is_empty() { u.title = ss(&format!("вложения: {}", t.attachments.iter().map(|x| x.1.clone()).collect::<Vec<_>>().join(", "))); }
            t.feed.push(u);
            if t.feed.iter().filter(|f| f.kind == "user").count() == 1 && t.title == "Новая беседа" {
                t.title = text.chars().take(36).collect::<String>().trim().to_string();
            }
        }
        t.attachments.clear(); t.draft.clear();
        t.mode = "running".into(); t.live = "думает…".into(); t.epoch += 1;
        let p = data::provider(&t.provider);
        let _ = memory_source;
        (t.id, t.epoch, p.label.to_string(), t.model.clone(), t.effort.clone())
    };
    let w = ui.as_weak();
    let head = format!("{} · {}", model_name, if effort.is_empty() { "—".into() } else { effort });
    let lab = label.to_uppercase();
    step(&w, sh, tid, epoch, 700, move |t| { t.feed.push(with_meta(item("turn-head", &lab, ""), &head)); t.live = "читает файлы проекта…".into(); });
    step(&w, sh, tid, epoch, 1500, |t| { t.feed.push(item("process", "процесс · 2 шага", "1. Прочитал относящиеся файлы.\n2. Сверил с прошлым ответом в этой вкладке.")); t.live = "проверяет вариант…".into(); });
    let lab2 = label.to_lowercase();
    step(&w, sh, tid, epoch, 2300, move |t| { t.feed.push(item("tool", &format!("{}:", lab2), "чтение view/composer.slint")); t.live = "пишет ответ…".into(); });
    let ms_ = if long { 30_000 } else { 3400 };
    let memsrc = sh.borrow().memory_source && sh.borrow().memory_on;
    step(&w, sh, tid, epoch, ms_, move |t| {
        t.feed.push(item("answer", "", "Демо-ответ: композер вернул выбор исполнителя, модели и усилия прямо под строку ввода; верхняя полоса отделяет вкладки от оконных кнопок. Настоящий CLI здесь не запускался."));
        if memsrc { t.feed.push(item("process", "из памяти: 1 подсказка · источник", "«Отвечать по-русски, коротко» — личная область. Исправить можно в Настройках → Память.")); }
        t.mode = "idle".into(); t.live.clear(); t.context = state::after_send(t.context);
    });
}

fn main() -> Result<(), slint::PlatformError> {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| args.iter().find_map(|a| a.strip_prefix(&format!("--{name}=")).map(String::from));
    let flag = |name: &str| args.iter().any(|a| a == &format!("--{name}"));
    let home = arg("home").map(PathBuf::from).unwrap_or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("demo-home"))).unwrap_or_else(|| PathBuf::from("demo-home")));

    let ui = AppWindow::new()?;
    let mut app = App {
        tabs: vec![
            new_tab(1, Kind::Chat, "codex", "Луна в палитре моря", "fractal", demo_feed_codex()),
            new_tab(2, Kind::Chat, "grok", "отчёт по кэшу", "", demo_feed_grok()),
            { let mut t = new_tab(3, Kind::Web, "codex", data::WEB_TITLE, "", vec![]); t.title = data::WEB_TITLE.into(); t },
            // r4: example surface — x.ai rendered by Fractal elements (static content in ui/xai.slint).
            { let mut t = new_tab(6, Kind::Web, "codex", "x.ai", "", vec![]); t.site = "xai".into(); t },
        ],
        closed: vec![
            { let mut t = new_tab(4, Kind::Chat, "deepseek", "разбор логов сборки", "fractal", demo_feed_grok()); t.mode = "idle".into(); t },
            new_tab(5, Kind::Chat, "openrouter", "ремонт индекса поиска по сессиям", "fractal", vec![]),
        ],
        active: 0, next_id: 7, companion: 1, active_models: BTreeMap::new(),
        collection: vec!["t3".into()], queue: vec![], now: None, playing: false, pos: 0.0,
        materials: vec![], works: vec![
            Work { id: "w1".into(), title: "Проверка контраста".into(), provider: "DeepSeek (официальный) через dsh".into(), state: "выполняется".into(), mode: String::new(), continuable: true,
                msgs: vec![SideMsg { author: ss("DEEPSEEK"), body: ss("Проверяю пары текст/фон в светлой и тёмной теме. Вторичный текст — около 4.6:1."), mine: false }] },
            Work { id: "w2".into(), title: "Сводка палитры".into(), provider: "Codex".into(), state: "готово".into(), mode: String::new(), continuable: false,
                msgs: vec![SideMsg { author: ss("CODEX"), body: ss("Палитра: #E6EAF0 / #F2F4F7 / #D8DEE8 / #1A2030. Diff: −#C04545, +#2F8F5B."), mine: false }] },
        ],
        side: None, assistant: "Grok".into(),
        assistant_msgs: vec![SideMsg { author: ss("АССИСТЕНТ"), body: ss("Я рядом. Могу обсудить выделенное на странице или ответ в беседе. Основного исполнителя не нагружаю."), mine: false }],
        memory_on: true, memory_source: false, memory_shown: false,
        selection: String::new(), sel_target: 1, web_note: String::new(), web_default: None, web_ratio: 0.56, aggs: vec![], agg_filter: String::new(), toast_gen: 0, confirm: None,
        store: store::Store { path: home.join("fractal-moonsilver-demo.txt") }, seq: 0,
    };
    app.tabs[1].context = 22.0;
    load(&ui, &mut app);
    if flag("dark") { ui.global::<Shell>().set_dark(true); }
    if flag("light") { ui.global::<Shell>().set_dark(false); }
    if flag("still") { ui.global::<Shell>().set_motion(false); }
    // COLOR PROBE only: derive surfaces from one background by mixing toward white (neutral, not teal).
    // Defaults already bake the neutral probe palette; these flags override if passed.
    if let Some(hex) = arg("probe-bg") {
        if let Ok(v) = u32::from_str_radix(hex.trim_start_matches('#'), 16) {
            let bg = [((v >> 16) & 255) as f32, ((v >> 8) & 255) as f32, (v & 255) as f32];
            let mixc = |t: f32| { let c: Vec<u8> = (0..3).map(|i| (bg[i] + (255.0 - bg[i]) * t).round().clamp(0.0, 255.0) as u8).collect(); slint::Color::from_rgb_u8(c[0], c[1], c[2]) };
            let p = ui.global::<Palette>();
            p.set_dk_bg(mixc(0.0)); p.set_dk_surface(mixc(0.03)); p.set_dk_recess(mixc(0.06)); p.set_dk_bubble(mixc(0.08));
            p.set_dk_term_bg(mixc(-0.03)); p.set_dk_term_head(mixc(0.025));
        }
    }
    // Optional overrides for chrome, rails, term, tertiary (probe only).
    {
        let parse = |name: &str| arg(name).and_then(|h| u32::from_str_radix(h.trim_start_matches('#'), 16).ok())
            .map(|v| slint::Color::from_rgb_u8(((v >> 16) & 255) as u8, ((v >> 8) & 255) as u8, (v & 255) as u8));
        let p = ui.global::<Palette>();
        if let Some(c) = parse("probe-chrome") { p.set_dk_chrome(c); }
        if let Some(c) = parse("probe-left") { p.set_dk_rail_left(c); }
        if let Some(c) = parse("probe-right") { p.set_dk_rail_right(c); }
        if let Some(c) = parse("probe-term") { p.set_dk_term_bg(c); }
        if let Some(c) = parse("probe-term-head") { p.set_dk_term_head(c); }
        if let Some(c) = parse("probe-ter") { p.set_dk_tertiary(c); }
    }
    let ws = ui.global::<WebState>();
    ws.set_url(ss(data::WEB_URL)); ws.set_title(ss(data::WEB_TITLE));
    ws.set_paragraphs(model(data::WEB_PARAS.iter().map(|p| ss(p)).collect()));
    let sh: Shared = Rc::new(RefCell::new(app));
    sync_all(&ui, &sh.borrow());
    ui.global::<Palette>().set_phase(if ui.global::<Shell>().get_dark() { 1.0 } else { 0.0 });

    wire(&ui, &sh);

    // Size / position for reproducible checks.
    if let Some(sz) = arg("size") { if let Some((w, h)) = sz.split_once('x') { if let (Ok(w), Ok(h)) = (w.parse::<f32>(), h.parse::<f32>()) { ui.window().set_size(slint::LogicalSize::new(w, h)); } } }
    if let Some(pos) = arg("pos") { if let Some((x, y)) = pos.split_once(',') { if let (Ok(x), Ok(y)) = (x.parse::<i32>(), y.parse::<i32>()) { ui.window().set_position(slint::PhysicalPosition::new(x, y)); } } }

    // Ambient loop: theme tween, grain dissolve, sea drift, sea level, media clock, window state.
    let theme0 = if ui.global::<Shell>().get_dark() { 1.0 } else { 0.0 };
    let mut theme = Tween::new(theme0, 0.45);
    let sea = Rc::new(RefCell::new(Tween::new(38.0, 1.8)));
    let tiles = [ui.get_grain_tile0(), ui.get_grain_tile1(), ui.get_grain_tile2(), ui.get_grain_tile3()];
    let timer = slint::Timer::default();
    let (w, s2, sea2) = (ui.as_weak(), sh.clone(), sea.clone());
    let (mut elapsed, mut last, mut prev_pair) = (0.0f32, Instant::now(), usize::MAX);
    let mut media_acc = 0.0f32;
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(40), move || {
        let Some(ui) = w.upgrade() else { return };
        let now = Instant::now(); let dt = (now - last).as_secs_f32().min(0.1); last = now;
        let shell = ui.global::<Shell>();
        theme.to(if shell.get_dark() { 1.0 } else { 0.0 });
        ui.global::<Palette>().set_phase(theme.value());
        let maxed = ui.window().is_maximized();
        if shell.get_maximized() != maxed { shell.set_maximized(maxed); }
        { let a = s2.borrow(); if let Some(ci) = a.chat_index() { sea2.borrow_mut().to(a.tabs[ci].context); } ui.global::<ChatState>().set_context(sea2.borrow().value()); }
        ui.set_sea_level(sea2.borrow().value());
        let minimized = ui.window().is_minimized();
        if shell.get_motion() && !minimized {
            elapsed += dt; ui.set_drift(elapsed * 2.8);
            let dur = 2.8f32; let cycle = elapsed / dur; let pair = cycle.floor() as usize % 4;
            let amb = ui.global::<Ambient>();
            if pair != prev_pair { amb.set_grain_a(tiles[pair].clone()); amb.set_grain_b(tiles[(pair + 1) % 4].clone()); prev_pair = pair; }
            amb.set_mix(state::smooth((cycle.fract() * dur - (dur - 1.2)) / 1.2));
        }
        // Simulated media clock (no audio device is used).
        let tick = { let mut a = s2.borrow_mut();
            if a.playing { a.pos += dt; media_acc += dt;
                if let Some(t) = a.now.as_ref().and_then(|id| a.track(id)) { if a.pos >= t.secs as f32 { a.pos = 0.0; if !a.queue.is_empty() { let n = a.queue.remove(0); a.now = Some(n); } else { a.playing = false; } } }
                if media_acc > 0.5 { media_acc = 0.0; true } else { false } } else { false } };
        if tick { sync_media(&ui, &s2.borrow()); }
    });
    // Mascot loop (approved 153-frame sequence, 16 fps), pauses with motion or when minimised.
    let mascot_timer = slint::Timer::default();
    let mut clock = mascot::FrameClock::new(ui.global::<MascotFrames>().get_light().row_count(), 16);
    let (wm, mut mlast) = (ui.as_weak(), Instant::now());
    mascot_timer.start(slint::TimerMode::Repeated, Duration::from_micros(62_500), move || {
        if let Some(ui) = wm.upgrade() {
            let now = Instant::now(); let dt = now - mlast; mlast = now;
            let i = clock.advance(dt, ui.global::<Shell>().get_motion() && !ui.window().is_minimized()) as i32;
            if ui.get_mascot_frame() != i { ui.set_mascot_frame(i); }
        }
    });

    // Layout is only final after the first frames: pin the feed to its latest turn then.
    { let w = ui.as_weak(); slint::Timer::single_shot(Duration::from_millis(180), move || { if let Some(ui) = w.upgrade() { ui.invoke_feed_bottom(); } }); }
    if let Some(scene) = arg("scene") { let w = ui.as_weak(); let s = sh.clone(); slint::Timer::single_shot(Duration::from_millis(250), move || { if let Some(ui) = w.upgrade() { apply_scene(&ui, &s, &scene); } }); }
    if flag("self-test") { schedule_self_test(&ui, &sh); }
    if let Some(ms) = arg("exit-after").and_then(|x| x.parse::<u64>().ok()) { slint::Timer::single_shot(Duration::from_millis(ms), || { let _ = slint::quit_event_loop(); }); }
    let wr = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(600), move || { if let Some(ui) = wr.upgrade() { let s = ui.window().size(); eprintln!("READY {}x{} scale={}", s.width, s.height, ui.window().scale_factor()); } });
    let r = ui.run();
    save(&ui, &sh.borrow());
    r
}

fn resize_dir(d: &str) -> Option<slint::winit_030::winit::window::ResizeDirection> {
    use slint::winit_030::winit::window::ResizeDirection as R;
    Some(match d { "n" => R::North, "s" => R::South, "e" => R::East, "w" => R::West, "ne" => R::NorthEast, "nw" => R::NorthWest, "se" => R::SouthEast, "sw" => R::SouthWest, _ => return None })
}

fn wire(ui: &AppWindow, sh: &Shared) {
    use slint::winit_030::WinitWindowAccessor;
    let shell = ui.global::<Shell>();
    // --- real window actions ---
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_window_action(move |a| { let Some(ui) = w.upgrade() else { return };
        match a.as_str() {
            "min" => ui.window().set_minimized(true),
            "max" => { let m = !ui.window().is_maximized(); ui.window().set_maximized(m); ui.global::<Shell>().set_maximized(m); }
            _ => { save(&ui, &s.borrow()); let _ = ui.hide(); let _ = slint::quit_event_loop(); }
        } }); }
    { let w = ui.as_weak(); shell.on_drag(move || { if let Some(ui) = w.upgrade() { ui.window().with_winit_window(|ww| { let _ = ww.drag_window(); }); } }); }
    { let w = ui.as_weak(); shell.on_resize(move |d| { if let (Some(ui), Some(dir)) = (w.upgrade(), resize_dir(&d)) { ui.window().with_winit_window(|ww| { let _ = ww.drag_resize_window(dir); }); } }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_persist(move || { if let Some(ui) = w.upgrade() { save(&ui, &s.borrow()); sync_settings(&ui, &s.borrow()); } }); }

    // --- tabs ---
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_tab_select(move |i| { let Some(ui) = w.upgrade() else { return };
        let mut a = s.borrow_mut(); if i < 0 || i as usize >= a.tabs.len() { return; }
        a.active = i as usize; if a.tabs[a.active].kind == Kind::Chat { a.companion = a.tabs[a.active].id; }
        ui.global::<Shell>().set_overlay(ss(""));
        drop(a); let a = s.borrow(); sync_tabs(&ui, &a); sync_nav(&ui, &a); sync_chat(&ui, &a, true); sync_web(&ui, &a); }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_tab_close(move |i| { let Some(ui) = w.upgrade() else { return }; close_tab(&ui, &s, i as usize); }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_new_tab(move |k| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); let id = a.next_id; a.next_id += 1;
          let dflt = a.web_default.unwrap_or(false);
          let t = if k == "web" { let mut t = new_tab(id, Kind::Web, "codex", data::WEB_TITLE, "", vec![]); t.title = data::WEB_TITLE.into(); t.split = dflt; t } else { new_tab(id, Kind::Chat, "codex", "Новая беседа", "", vec![]) };
          let at = (a.active + 1).min(a.tabs.len()); a.tabs.insert(at, t); a.active = at; if k != "web" { a.companion = id; } }
        ui.global::<Shell>().set_overlay(ss(""));
        sync_all(&ui, &s.borrow()); ui.invoke_focus_composer(); }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_nav_open(move |id| { let Some(ui) = w.upgrade() else { return }; open_session(&ui, &s, id.parse().unwrap_or(-1)); }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_journal_action(move |id, act| { let Some(ui) = w.upgrade() else { return };
        let id: i32 = id.parse().unwrap_or(-1);
        if act == "open" { open_session(&ui, &s, id); return; }
        let title = { let a = s.borrow(); a.tabs.iter().chain(a.closed.iter()).find(|t| t.id == id).map(|t| format!("{}: {}", data::provider(&t.provider).label, t.title)).unwrap_or_default() };
        s.borrow_mut().confirm = Some(("delete".into(), id));
        let sh = ui.global::<Shell>();
        sh.set_confirm_title(ss(&format!("Удалить сессию «{}»?", title)));
        sh.set_confirm_body(ss("Сохранённая история этой сессии будет удалена из Fractal. Если вкладка открыта, она закроется. Это отдельное действие: не Stop и не очистка контекста. В демо удаляется только запись макета."));
        sh.set_confirm_ok(ss("Удалить сессию")); sh.set_confirm_kind(ss("delete")); }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_confirm_result(move |ok| { let Some(ui) = w.upgrade() else { return };
        ui.global::<Shell>().set_confirm_kind(ss(""));
        let c = s.borrow_mut().confirm.take();
        let Some((kind, id)) = c else { return }; if !ok { return; }
        match kind.as_str() {
            "delete" => {
                { let mut a = s.borrow_mut(); a.closed.retain(|t| t.id != id); }
                let idx = s.borrow().tabs.iter().position(|t| t.id == id);
                if let Some(i) = idx { close_tab(&ui, &s, i); s.borrow_mut().closed.retain(|t| t.id != id); }
                sync_all(&ui, &s.borrow()); toast(&ui, &s, "Сессия удалена из журнала (демо)", "");
            }
            "clear" => {
                { let mut a = s.borrow_mut(); if let Some(t) = a.tab_by_id(id) { t.context = 0.0; t.feed.push(item("system", "Контекст очищен (/clear) · лента ниже — для чтения, CLI начнёт заново", "")); } }
                let a = s.borrow(); sync_chat(&ui, &a, false); ui.invoke_feed_bottom();
            }
            _ => {}
        } }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_toast_act(move || { let Some(ui) = w.upgrade() else { return };
        let last = s.borrow().closed.last().map(|t| t.id);
        ui.global::<Shell>().set_toast(ss(""));
        if let Some(id) = last { open_session(&ui, &s, id); } }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_settings_nav(move |sec| { let Some(ui) = w.upgrade() else { return };
        let g = ui.global::<Shell>(); g.set_settings_section(sec); g.set_settings_sub(ss("")); sync_providers(&ui, &s.borrow()); }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_agg_search_edited(move |t| { let Some(ui) = w.upgrade() else { return };
        s.borrow_mut().agg_filter = t.to_string(); sync_providers(&ui, &s.borrow()); }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_provider_act(move |act, id| { let Some(ui) = w.upgrade() else { return }; provider_act(&ui, &s, &act, &id); }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_setting_toggled(move |id, on| { let Some(ui) = w.upgrade() else { return }; setting(&ui, &s, &id, on); }); }
    { let w = ui.as_weak(); let s = sh.clone(); shell.on_demo(move |id| { if let Some(ui) = w.upgrade() { apply_scene(&ui, &s, &id); } }); }

    // --- chat ---
    let cs = ui.global::<ChatState>();
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_draft_edited(move |t| { let Some(ui) = w.upgrade() else { return };
        let mut a = s.borrow_mut(); let Some(ci) = a.chat_index() else { return }; a.tabs[ci].draft = t.to_string();
        let p = data::provider(&a.tabs[ci].provider);
        let cs = ui.global::<ChatState>();
        let typed = t.as_str();
        if typed.starts_with('/') && !typed.contains(char::is_whitespace) {
            let q = &typed[1..];
            let mut items: Vec<Choice> = data::catalog(p.catalog).iter().filter(|(c, _)| c.starts_with(q)).map(|(c, d)| Choice { id: ss(c), title: ss(&format!("/{c}")), detail: ss(d), enabled: true }).collect();
            items.extend(data::catalog(p.catalog).iter().filter(|(c, _)| !c.starts_with(q) && c.contains(q)).map(|(c, d)| Choice { id: ss(c), title: ss(&format!("/{c}")), detail: ss(d), enabled: true }));
            cs.set_slash_open(true); cs.set_slash_cursor(0); cs.set_slash_items(model(items));
        } else if cs.get_slash_open() { cs.set_slash_open(false); } }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_slash_pick(move |id| { let Some(ui) = w.upgrade() else { return };
        let t = format!("/{} ", id);
        { let mut a = s.borrow_mut(); if let Some(ci) = a.chat_index() { a.tabs[ci].draft = t.clone(); } }
        ui.global::<ChatState>().set_slash_open(false); ui.invoke_set_draft(ss(&t)); ui.invoke_focus_composer(); }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_submit(move |text| { let Some(ui) = w.upgrade() else { return };
        let text = text.trim().to_string();
        let Some(ci) = s.borrow().chat_index() else { return };
        { let a = s.borrow(); let t = &a.tabs[ci]; if t.mode != "idle" { return; } if text.is_empty() && t.attachments.is_empty() { return; } }
        if text.starts_with('/') {
            let cmd = text[1..].split_whitespace().next().unwrap_or("").to_string();
            let p = data::provider(&s.borrow().tabs[ci].provider);
            if !data::catalog(p.catalog).iter().any(|(c, _)| *c == cmd) {
                toast(&ui, &s, &format!("Команды /{} нет в каталоге {} — черновик сохранён, ничего не отправлено", cmd, p.harness), ""); return;
            }
            if cmd == "compact" || cmd == "clear" { { let mut a = s.borrow_mut(); a.tabs[ci].draft.clear(); } ui.invoke_set_draft(ss("")); ui.global::<ChatState>().invoke_context_action(ss(&cmd)); return; }
            { let mut a = s.borrow_mut(); let t = &mut a.tabs[ci]; t.feed.push(item("system", &format!("/{} передана {} (демо: CLI не запускается)", cmd, p.harness), "")); t.draft.clear(); }
            ui.invoke_set_draft(ss("")); let a = s.borrow(); sync_chat(&ui, &a, false); ui.invoke_feed_bottom(); return;
        }
        start_turn(&ui, &s, ci, &text, false);
        ui.invoke_set_draft(ss(""));
        let a = s.borrow(); sync_tabs(&ui, &a); sync_nav(&ui, &a); sync_chat(&ui, &a, false); sync_web(&ui, &a); ui.invoke_feed_bottom(); }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_stop(move || { let Some(ui) = w.upgrade() else { return };
        let (tid, epoch) = { let mut a = s.borrow_mut(); let Some(ci) = a.chat_index() else { return }; let t = &mut a.tabs[ci];
            if t.mode != "running" { return; } t.mode = "stopping".into(); t.live = "остановка запрошена · ждём подтверждения CLI…".into(); t.epoch += 1; (t.id, t.epoch) };
        { let a = s.borrow(); sync_chat(&ui, &a, false); }
        step(&ui.as_weak(), &s, tid, epoch, 900, |t| { t.mode = "idle".into(); t.live.clear(); t.feed.push(item("stopped", "Остановлено по вашему запросу · CLI подтвердил остановку · контекст и сессия сохранены", "")); }); }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_provider_picked(move |pid| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); let Some(ci) = a.chat_index() else { return };
          let models = a.models_for(&pid);
          let t = &mut a.tabs[ci];
          if t.mode == "running" || t.mode == "stopping" || t.provider == pid.as_str() { return; }
          let old = data::provider(&t.provider).label; let p = data::provider(&pid);
          let was_terminal = t.mode == "terminal";
          t.provider = pid.to_string(); t.model = models.first().cloned().unwrap_or_else(|| p.models[0].into()); t.effort = p.default_effort.into();
          t.mode = "idle".into();
          t.feed.push(item("system", &if was_terminal { format!("Исполнитель: {old} → {} · новая родная сессия, ввод снова доступен · терминал {old} работает отдельно", p.label) }
              else { format!("Исполнитель: {old} → {} · история вкладки сохранена, подключена его родная сессия", p.label) }, "")); }
        let a = s.borrow(); sync_tabs(&ui, &a); sync_nav(&ui, &a); sync_chat(&ui, &a, false); sync_web(&ui, &a); ui.invoke_feed_bottom(); }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_model_picked(move |m| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); if let Some(ci) = a.chat_index() { a.tabs[ci].model = m.to_string(); } } sync_chat(&ui, &s.borrow(), false); }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_effort_picked(move |m| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); if let Some(ci) = a.chat_index() { a.tabs[ci].effort = m.to_string(); } } sync_chat(&ui, &s.borrow(), false); }); }
    { let w = ui.as_weak(); cs.on_configure_models(move || { if let Some(ui) = w.upgrade() { let g = ui.global::<Shell>(); g.set_overlay(ss("settings")); g.set_settings_section(ss("providers")); g.set_settings_sub(ss("")); } }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_attach(move || { let Some(ui) = w.upgrade() else { return };
        let msg = { let mut a = s.borrow_mut(); let Some(ci) = a.chat_index() else { return }; a.seq += 1; let n = a.seq;
            let (title, msg) = if let Some((_, ex, _)) = a.materials.last() { (format!("материал «{}…»", ex.chars().take(18).collect::<String>()), "Последний материал добавлен вложением. Ничего не отправлено.") }
                else { ("notes.md (демо)".to_string(), "Демо-вложение добавлено в черновик. Выбор файла в статике не открывается.") };
            a.tabs[ci].attachments.push((format!("a{n}"), title)); msg };
        sync_chat(&ui, &s.borrow(), false); toast(&ui, &s, msg, ""); }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_attach_remove(move |id| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); if let Some(ci) = a.chat_index() { a.tabs[ci].attachments.retain(|x| x.0 != id.as_str()); } } sync_chat(&ui, &s.borrow(), false); }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_context_action(move |act| { let Some(ui) = w.upgrade() else { return };
        let Some(ci) = s.borrow().chat_index() else { return };
        if act == "compact" {
            { let mut a = s.borrow_mut(); let t = &mut a.tabs[ci]; t.context = 20.0; t.feed.push(item("system", &format!("Контекст сжат (/compact {}) · сообщения в ленте сохранены", data::provider(&t.provider).harness), "")); }
            let a = s.borrow(); sync_chat(&ui, &a, false); ui.invoke_feed_bottom();
        } else if act == "clear" {
            let (id, label) = { let a = s.borrow(); (a.tabs[ci].id, data::provider(&a.tabs[ci].provider).label) };
            s.borrow_mut().confirm = Some(("clear".into(), id));
            let sh = ui.global::<Shell>();
            sh.set_confirm_title(ss("Очистить контекст этой беседы?"));
            sh.set_confirm_body(ss(&format!("{label} начнёт контекст заново (/clear). Лента в Fractal останется для чтения. Сессия и её история в журнале не удаляются. Это не Stop и не удаление.")));
            sh.set_confirm_ok(ss("Очистить контекст")); sh.set_confirm_kind(ss("clear"));
        } }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_session_action(move |act| { let Some(ui) = w.upgrade() else { return };
        let Some(ci) = s.borrow().chat_index() else { return };
        match act.as_str() {
            "terminal" => { { let mut a = s.borrow_mut(); let t = &mut a.tabs[ci]; if t.mode == "running" { t.epoch += 1; }
                    t.mode = "terminal".into(); t.terminal_of = t.provider.clone();
                    t.feed.push(item("system", &format!("Сессия передана в терминал · {} продолжает её без обработки Fractal (демо: терминал не запускается)", data::provider(&t.provider).label), "")); } }
            "reclaim" => { let mut a = s.borrow_mut(); let t = &mut a.tabs[ci]; t.mode = "idle".into(); t.feed.push(item("system", "Управление возвращено во Fractal · ввод снова принимается", "")); }
            "close" => { close_tab(&ui, &s, ci); return; }
            "journal" => { ui.global::<Shell>().set_overlay(ss("journal")); return; }
            _ => {}
        }
        let a = s.borrow(); sync_tabs(&ui, &a); sync_nav(&ui, &a); sync_chat(&ui, &a, false); ui.invoke_feed_bottom(); }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_feed_toggle(move |i| { let Some(ui) = w.upgrade() else { return };
        // Update only this row in place: the feed keeps its scroll position, nothing above moves.
        let row = { let mut a = s.borrow_mut(); let Some(ci) = a.chat_index() else { return }; let Some(f) = a.tabs[ci].feed.get_mut(i as usize) else { return }; f.open = !f.open; f.clone() };
        let m = ui.global::<ChatState>().get_feed();
        if (i as usize) < m.row_count() { m.set_row_data(i as usize, row); } else { sync_chat(&ui, &s.borrow(), false); } }); }
    { let s = sh.clone(); let w = ui.as_weak(); cs.on_feed_act(move |act, link| { let Some(ui) = w.upgrade() else { return };
        match act.as_str() {
            "diff" => { let sh = ui.global::<Shell>(); sh.set_diff_title(ss("view / palette.slint"));
                let mut d = item("diff", "view / palette.slint", ""); d.meta = ss("полностью");
                set_diff(&mut d, &[(" ", "export global Palette {"), (" ", "    in-out property <float> phase: 0;"), ("-", "    out property <color> bg: #100C09;"), ("-", "    out property <color> fg: #F5E8D4;"),
                    ("+", "    out property <color> bg: #E6EAF0.mix(#141A24, 1 - phase);"), ("+", "    out property <color> fg: #1A2030.mix(#E6EAF0, 1 - phase);"), (" ", "    out property <color> line: #1A203024;"), (" ", "}")], 1, 1);
                sh.set_diff_feed(model(vec![d])); sh.set_overlay(ss("diff")); }
            "work" => { s.borrow_mut().side = Some(link.to_string()); sync_side(&ui, &s.borrow()); }
            "memory-settings" => { let mut a = s.borrow_mut(); a.memory_shown = true; drop(a); ui.global::<Shell>().set_overlay(ss("settings")); ui.global::<Shell>().set_settings_section(ss("memory")); ui.global::<Shell>().set_settings_sub(ss("")); sync_settings(&ui, &s.borrow()); }
            _ => {}
        } }); }

    // --- side: sub-agents & assistant ---
    let sd = ui.global::<SideState>();
    { let s = sh.clone(); let w = ui.as_weak(); sd.on_open_work(move |id| { if let Some(ui) = w.upgrade() { s.borrow_mut().side = Some(id.to_string()); sync_side(&ui, &s.borrow()); } }); }
    { let s = sh.clone(); let w = ui.as_weak(); sd.on_close(move || { if let Some(ui) = w.upgrade() { s.borrow_mut().side = None; sync_side(&ui, &s.borrow()); } }); }
    { let s = sh.clone(); let w = ui.as_weak(); sd.on_send(move |t| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); let Some(id) = a.side.clone() else { return };
          if let Some(wk) = a.works.iter_mut().find(|x| x.id == id) { if !wk.continuable { return; }
            wk.msgs.push(SideMsg { author: ss("ВЫ"), body: t.clone(), mine: true });
            wk.msgs.push(SideMsg { author: ss("DEEPSEEK"), body: ss("Принято в эту фоновую сессию (демо). Основная беседа и её черновик не затронуты."), mine: false }); } }
        sync_side(&ui, &s.borrow()); }); }
    { let s = sh.clone(); let w = ui.as_weak(); sd.on_assistant_send(move |t| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut();
          if a.assistant == "нет" { a.assistant_msgs.push(SideMsg { author: ss("FRACTAL"), body: ss("Ассистент выключен в настройках. Сессии, браузер, материалы и медиа работают без него."), mine: false }); }
          else { a.assistant_msgs.push(SideMsg { author: ss("ВЫ"), body: t.clone(), mine: true });
                 let n = a.assistant.to_uppercase(); a.assistant_msgs.push(SideMsg { author: ss(&n), body: ss("Демо-ответ ассистента. В основную беседу ничего не отправлено."), mine: false }); } }
        sync_side(&ui, &s.borrow()); }); }
    { let s = sh.clone(); let w = ui.as_weak(); sd.on_material_act(move |act, id| { let Some(ui) = w.upgrade() else { return };
        let msg = { let mut a = s.borrow_mut();
            if act == "remove" { a.materials.retain(|m| m.0 != id.as_str()); "Материал убран".to_string() }
            else { let Some(m) = a.materials.iter().find(|m| m.0 == id.as_str()).cloned() else { return };
                   let Some(ci) = a.chat_index() else { return }; a.seq += 1; let n = a.seq;
                   a.tabs[ci].attachments.push((format!("a{n}"), format!("«{}…»", m.1.chars().take(22).collect::<String>())));
                   format!("Прикреплено к «{}» как вложение черновика. Ничего не отправлено.", a.tabs[ci].title) } };
        save(&ui, &s.borrow()); let a = s.borrow(); sync_side(&ui, &a); sync_chat(&ui, &a, false); drop(a); toast(&ui, &s, &msg, ""); }); }

    // --- web page ---
    let wsg = ui.global::<WebState>();
    { let s = sh.clone(); let w = ui.as_weak(); wsg.on_select(move |i, anchor, cursor| { let Some(ui) = w.upgrade() else { return };
        let p = data::WEB_PARAS.get(i as usize).copied().unwrap_or("");
        let (a0, b0) = (anchor.min(cursor).max(0) as usize, anchor.max(cursor).max(0) as usize);
        let txt = if b0 <= p.len() && p.is_char_boundary(a0) && p.is_char_boundary(b0) { p[a0..b0].trim().to_string() } else { String::new() };
        let mut a = s.borrow_mut();
        if txt.is_empty() && a.selection.is_empty() { return; }
        if !txt.is_empty() { a.selection = txt; a.web_note.clear(); } else { return; }
        drop(a); sync_web(&ui, &s.borrow()); }); }
    { let s = sh.clone(); let w = ui.as_weak(); wsg.on_target_picked(move |id| { let Some(ui) = w.upgrade() else { return };
        s.borrow_mut().sel_target = id.parse().unwrap_or(-1); sync_web(&ui, &s.borrow()); }); }
    { let s = sh.clone(); let w = ui.as_weak(); wsg.on_sel_action(move |act| { let Some(ui) = w.upgrade() else { return };
        let sel = s.borrow().selection.clone();
        match act.as_str() {
            "clear" => { let mut a = s.borrow_mut(); a.selection.clear(); a.web_note.clear(); }
            "save" => { let mut a = s.borrow_mut(); a.seq += 1; let id = format!("m{}", a.seq); a.materials.push((id, sel, format!("{} · {}", data::WEB_TITLE, data::WEB_URL)));
                a.web_note = "Сохранено в «Материалы» с источником. Ничего не отправлено.".into(); }
            "assistant" => { let mut a = s.borrow_mut(); a.assistant_msgs.push(SideMsg { author: ss("ЦИТАТА СО СТРАНИЦЫ"), body: ss(&format!("«{}»", sel)), mine: true });
                a.web_note = "Цитата передана боковому ассистенту. Основные беседы не затронуты.".into(); drop(a);
                let sh = ui.global::<Shell>(); sh.set_right_panel(ss("assistant")); if sh.get_right_mode() != "expanded" { sh.set_right_mode(ss("expanded")); } }
            "attach" => { let mut a = s.borrow_mut(); a.seq += 1; let n = a.seq; let tgt = a.sel_target;
                let idx = a.tabs.iter().position(|t| t.id == tgt && t.kind == Kind::Chat).or_else(|| a.tabs.iter().position(|t| t.kind == Kind::Chat));
                if let Some(i) = idx { a.tabs[i].attachments.push((format!("a{n}"), format!("«{}…» · {}", sel.chars().take(22).collect::<String>(), data::WEB_TITLE)));
                    let label = format!("{}: {}", data::provider(&a.tabs[i].provider).label, a.tabs[i].title);
                    a.web_note = format!("Прикреплено к «{label}» вложением. Сообщение не отправлено, черновик не изменён."); } }
            _ => {}
        }
        save(&ui, &s.borrow()); let a = s.borrow(); sync_web(&ui, &a); sync_side(&ui, &a); sync_chat(&ui, &a, false); }); }
    { let w = ui.as_weak(); let s = sh.clone(); wsg.on_chrome_toggle(move || { if let Some(ui) = w.upgrade() { let ws = ui.global::<WebState>(); ws.set_chrome(!ws.get_chrome()); let _ = &s; } }); }
    { let w = ui.as_weak(); let s = sh.clone(); wsg.on_split_toggle(move || { if let Some(ui) = w.upgrade() {
        // Hide/show the chat for THIS web tab only; the default for new tabs is not changed.
        { let mut a = s.borrow_mut(); let i = a.active; if a.tabs[i].kind == Kind::Web { a.tabs[i].split = !a.tabs[i].split; } }
        let a = s.borrow(); sync_web(&ui, &a); sync_chat(&ui, &a, true); } }); }
    { let w = ui.as_weak(); let s = sh.clone(); wsg.on_choose(move |beside| { if let Some(ui) = w.upgrade() {
        // One-time choice: asked on the first web tab, then new web tabs open by it.
        { let mut a = s.borrow_mut(); a.web_default = Some(beside); let i = a.active; if a.tabs[i].kind == Kind::Web { a.tabs[i].split = beside; } }
        save(&ui, &s.borrow()); let a = s.borrow(); sync_web(&ui, &a); sync_chat(&ui, &a, true); } }); }
    { let w = ui.as_weak(); let s = sh.clone(); wsg.on_ratio_done(move |r| { if let Some(ui) = w.upgrade() {
        s.borrow_mut().web_ratio = r.clamp(0.25, 0.8); save(&ui, &s.borrow()); } }); }
    { let w = ui.as_weak(); let s = sh.clone(); wsg.on_go(move |_| { if let Some(ui) = w.upgrade() { toast(&ui, &s, "Демо-страница перезагружена (локальная, без сети)", ""); } }); }

    // --- media (simulated clock, no audio) ---
    let ms = ui.global::<MediaState>();
    { let s = sh.clone(); let w = ui.as_weak(); ms.on_play(move |id| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); a.now = Some(id.to_string()); a.playing = true; a.pos = 0.0; } sync_media(&ui, &s.borrow()); }); }
    { let s = sh.clone(); let w = ui.as_weak(); ms.on_toggle(move || { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); if a.now.is_some() { a.playing = !a.playing; } } sync_media(&ui, &s.borrow()); }); }
    { let s = sh.clone(); let w = ui.as_weak(); ms.on_next(move || { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); if !a.queue.is_empty() { let n = a.queue.remove(0); a.now = Some(n); a.pos = 0.0; a.playing = true; } } save(&ui, &s.borrow()); sync_media(&ui, &s.borrow()); }); }
    { let s = sh.clone(); let w = ui.as_weak(); ms.on_queue_add(move |id| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); if !a.queue.iter().any(|x| x == id.as_str()) { a.queue.push(id.to_string()); } } save(&ui, &s.borrow()); sync_media(&ui, &s.borrow()); }); }
    { let s = sh.clone(); let w = ui.as_weak(); ms.on_collect(move |id| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); if !a.collection.iter().any(|x| x == id.as_str()) { a.collection.push(id.to_string()); } } save(&ui, &s.borrow()); sync_media(&ui, &s.borrow());
        toast(&ui, &s, "Ссылка сохранена в коллекцию. Файл не скачивается.", ""); }); }
    { let s = sh.clone(); let w = ui.as_weak(); ms.on_remove(move |list, id| { let Some(ui) = w.upgrade() else { return };
        { let mut a = s.borrow_mut(); if list == "queue" { a.queue.retain(|x| x != id.as_str()); } else { a.collection.retain(|x| x != id.as_str()); } }
        save(&ui, &s.borrow()); sync_media(&ui, &s.borrow()); }); }
}

fn open_session(ui: &AppWindow, s: &Shared, id: i32) {
    { let mut a = s.borrow_mut();
      if let Some(i) = a.tabs.iter().position(|t| t.id == id) { a.active = i; a.companion = id; }
      else if let Some(i) = a.closed.iter().position(|t| t.id == id) {
          let mut t = a.closed.remove(i); t.mode = "idle".into();
          t.feed.push(item("system", "Вкладка возвращена из журнала · CLI запущен заново и подключил ту же родную сессию (демо)", ""));
          let at = a.tabs.len(); a.tabs.push(t); a.active = at; a.companion = id;
      } }
    ui.global::<Shell>().set_overlay(ss(""));
    sync_all(ui, &s.borrow()); ui.invoke_feed_bottom();
}

fn close_tab(ui: &AppWindow, s: &Shared, i: usize) {
    let msg = { let mut a = s.borrow_mut(); if i >= a.tabs.len() { return; }
        let mut t = a.tabs.remove(i);
        let chat = t.kind == Kind::Chat;
        if chat { t.epoch += 1; if t.mode != "terminal" { t.mode = "closed".into(); } a.closed.push(t); }
        if a.tabs.is_empty() { let id = a.next_id; a.next_id += 1; a.tabs.push(new_tab(id, Kind::Chat, "codex", "Новая беседа", "", vec![])); a.companion = id; }
        if a.active > i { a.active -= 1; } else if a.active == i { a.active = i.min(a.tabs.len() - 1); }
        if a.active >= a.tabs.len() { a.active = a.tabs.len() - 1; }
        if let Some(ci) = a.chat_index() { a.companion = a.tabs[ci].id; }
        chat };
    ui.global::<Shell>().set_overlay(ss(""));
    sync_all(ui, &s.borrow());
    if msg { toast(ui, s, "Вкладка закрыта · её CLI завершён · история — в журнале", "Вернуть"); }
}

fn setting(ui: &AppWindow, s: &Shared, id: &str, on: bool) {
    let sh = ui.global::<Shell>();
    match id {
        "dark" => sh.set_dark(on),
        "motion" => sh.set_motion(on),
        "memory-on" => { let mut a = s.borrow_mut(); a.memory_on = on; }
        "memory-source" => { let mut a = s.borrow_mut(); a.memory_source = on; }
        "memory-show" => { let mut a = s.borrow_mut(); a.memory_shown = !a.memory_shown; }
        "memory-fix" => { drop(sh); toast(ui, s, "Исправление записи памяти: в статике только показано место действия", ""); return; }
        "memory-forget" => { drop(sh); toast(ui, s, "«Забыть» удаляет запись памяти, не историю сессий. В статике не выполняется", ""); return; }
        _ if id.starts_with("assistant:") => { s.borrow_mut().assistant = id["assistant:".len()..].to_string(); }
        _ if id.starts_with("model:") => {
            let mut parts = id.splitn(3, ':'); parts.next(); let (p, m) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let mut a = s.borrow_mut(); let mut cur = a.models_for(p);
            if on { if !cur.iter().any(|x| x == m) { cur.push(m.into()); } } else if cur.len() > 1 { cur.retain(|x| x != m); }
            a.active_models.insert(p.into(), cur);
        }
        _ if id.starts_with("demo:") => { apply_scene(ui, s, &id[5..]); return; }
        _ => {}
    }
    save(ui, &s.borrow());
    let a = s.borrow(); sync_settings(ui, &a); sync_chat(ui, &a, false); sync_side(ui, &a);
}

fn provider_act(ui: &AppWindow, s: &Shared, act: &str, id: &str) {
    let sh = ui.global::<Shell>();
    match act {
        "open-native" => sh.set_settings_sub(ss(&format!("native:{}", id))),
        "open-agg" => { s.borrow_mut().agg_filter.clear(); sh.set_agg_search(ss("")); sh.set_settings_sub(ss(&format!("agg:{}", id))); }
        "add" => sh.set_settings_sub(ss("agg-new")),
        "back" => sh.set_settings_sub(ss("")),
        "confirm-add" => { { let mut a = s.borrow_mut(); if !a.aggs.iter().any(|x| x == id) { a.aggs.push(id.into()); } } save(ui, &s.borrow());
            toast(ui, s, &format!("{} добавлен (демо). Ключ не сохраняется", data::provider(id).label), ""); }
        "remove" => { { let mut a = s.borrow_mut(); a.aggs.retain(|x| x != id); } save(ui, &s.borrow()); sh.set_settings_sub(ss(""));
            toast(ui, s, "Поставщик убран из списка (демо). Модели пропали из настроек", ""); }
        "login" => { toast(ui, s, "Вход выполняет родной CLI в своём окне. В статике не запускается", ""); return; }
        "path" => { toast(ui, s, "Выбор файла CLI: в статике только показано место", ""); return; }
        "key" => { toast(ui, s, "Ключ вводится здесь и хранится в системном хранилище. В статике ключ не принимается", ""); return; }
        _ => {}
    }
    sync_providers(ui, &s.borrow());
}

fn apply_scene(ui: &AppWindow, s: &Shared, scene: &str) {
    let scene = scene.strip_prefix("demo:").unwrap_or(scene);
    let sh = ui.global::<Shell>();
    match scene {
        "running" => { sh.set_overlay(ss("")); let ci = { let mut a = s.borrow_mut(); a.active = 0; a.companion = a.tabs[0].id; 0 }; start_turn(ui, s, ci, "Проверь композер на узком окне и верни выбор модели под строку ввода.", true); sync_all(ui, &s.borrow()); ui.invoke_feed_bottom(); }
        "stopping" => { apply_scene(ui, s, "running"); let w = ui.as_weak(); slint::Timer::single_shot(Duration::from_millis(2600), move || { if let Some(ui) = w.upgrade() { ui.global::<ChatState>().invoke_stop(); } }); }
        "terminal" => { sh.set_overlay(ss("")); { let mut a = s.borrow_mut(); a.active = 0; } sync_all(ui, &s.borrow()); ui.global::<ChatState>().invoke_session_action(ss("terminal")); }
        "terminal-switched" => { apply_scene(ui, s, "terminal"); ui.global::<ChatState>().invoke_provider_picked(ss("grok")); }
        "memory-fault" => { sh.set_overlay(ss("")); { let mut a = s.borrow_mut(); a.active = 0; let mut n = item("notice", "Память временно недоступна", "Ответы идут без учёта памяти. Беседа работает как обычно; ничего делать не нужно."); n.action = ss("Подробнее"); n.link = ss("memory-settings"); a.tabs[0].feed.push(n); } sync_all(ui, &s.borrow()); ui.invoke_feed_bottom(); }
        "long" => { { let mut a = s.borrow_mut();
                a.tabs[0].title = "Очень длинное название беседы про перенос палитры Moon Silver в композер и обе рейки на узком окне".into();
                a.tabs[0].project = "fractal-очень-длинный-проект-с-путём-C:\\Users\\admin\\fractal\\dev\\sol\\gui-moonsilver-windows-20261116".into();
                a.tabs[0].provider = "openrouter".into(); a.tabs[0].model = "deepseek/deepseek-chat-v3".into(); a.tabs[0].effort.clear();
                a.tabs[0].feed.push(with_meta(item("user", "", "Проверь очень длинное сообщение без пробелов: C:\\Users\\admin\\fractal\\dev\\sol\\gui-moonsilver-windows-20261116\\work\\ui\\app.slint и ещё раз ту же строку, чтобы перенос был виден на узком окне."), "вы"));
                let mut d = item("diff", "C:/Users/admin/fractal/dev/sol/gui-moonsilver-windows-20261116/work/ui/very-long-component-name.slint", ""); d.meta = ss("diff"); d.action = ss("Открыть diff полностью"); d.link = ss("long");
                set_diff(&mut d, &[("-", "    property <length> composer-controls-width: root.width - left-rail-width - right-rail-width - 2 * horizontal-padding;"), ("+", "    property <length> composer-controls-width: max(0px, root.center-width - 64px);")], 41, 41);
                a.tabs[0].feed.push(d); a.active = 0; }
            sync_all(ui, &s.borrow()); ui.invoke_feed_bottom(); }
        "empty" => { sh.set_overlay(ss("")); sh.invoke_new_tab(ss("chat")); }
        "reset" => { { let mut a = s.borrow_mut(); a.tabs[0] = new_tab(1, Kind::Chat, "codex", "Луна в палитре моря", "fractal", demo_feed_codex()); a.active = 0; } sync_all(ui, &s.borrow()); }
        "web" => { sh.set_overlay(ss("")); let i = s.borrow().tabs.iter().position(|t| t.kind == Kind::Web); if let Some(i) = i { sh.invoke_tab_select(i as i32); } }
        "web-split" => { apply_scene(ui, s, "web"); { let mut a = s.borrow_mut(); a.web_default = Some(true); let i = a.active; a.tabs[i].split = true; } let a = s.borrow(); sync_web(ui, &a); sync_chat(ui, &a, true); }
        "web-page" => { apply_scene(ui, s, "web"); { let mut a = s.borrow_mut(); a.web_default = Some(true); let i = a.active; a.tabs[i].split = false; } let a = s.borrow(); sync_web(ui, &a); sync_chat(ui, &a, true); }
        "xai" => { sh.set_overlay(ss("")); { let mut a = s.borrow_mut(); if a.web_default.is_none() { a.web_default = Some(false); } }
            let i = s.borrow().tabs.iter().position(|t| t.site == "xai"); if let Some(i) = i { sh.invoke_tab_select(i as i32); }
            { let mut a = s.borrow_mut(); let i = a.active; a.tabs[i].split = false; } let a = s.borrow(); sync_web(ui, &a); sync_chat(ui, &a, true); }
        "xai-scrolled" => { apply_scene(ui, s, "xai"); ui.global::<WebState>().set_page_scroll(-1180.0); }
        "diff-collapsed" => { let i = s.borrow().tabs.get(0).and_then(|t| t.feed.iter().position(|f| f.kind == "diff")); if let Some(i) = i { ui.global::<ChatState>().invoke_feed_toggle(i as i32); } }
        "diff-full" => { sh.set_overlay(ss("")); ui.global::<ChatState>().invoke_feed_act(ss("diff"), ss("palette")); }
        "web-bar-hidden" => { ui.global::<WebState>().set_chrome(false); }
        "process-open" => { let i = s.borrow().tabs.get(0).and_then(|t| t.feed.iter().position(|f| f.kind == "process")); if let Some(i) = i { ui.global::<ChatState>().invoke_feed_toggle(i as i32); } }
        "web-select" => { apply_scene(ui, s, "web-split"); ui.global::<WebState>().invoke_select(1, 0, 105); }
        "side" => { sh.set_overlay(ss("")); sh.set_right_panel(ss("observe")); ui.global::<SideState>().invoke_open_work(ss("w1")); }
        "side-oneshot" => { ui.global::<SideState>().invoke_open_work(ss("w2")); }
        "media" => { let ms = ui.global::<MediaState>(); ms.invoke_queue_add(ss("t1")); ms.invoke_play(ss("t3")); sh.set_right_panel(ss("media")); if sh.get_right_mode() == "hidden" { sh.set_right_mode(ss("expanded")); } { let mut a = s.borrow_mut(); a.active = 0; } sync_all(ui, &s.borrow()); }
        "journal" => sh.set_overlay(ss("journal")),
        "settings" => sh.set_overlay(ss("settings")),
        "settings-native" => { sh.set_overlay(ss("settings")); drop(sh); provider_act(ui, s, "open-native", "codex"); }
        "settings-add" => { sh.set_overlay(ss("settings")); drop(sh); provider_act(ui, s, "add", ""); }
        "settings-agg" => { sh.set_overlay(ss("settings")); drop(sh); provider_act(ui, s, "open-agg", "openrouter"); }
        "settings-agg-added" => { sh.set_overlay(ss("settings")); drop(sh); provider_act(ui, s, "open-agg", "openrouter"); provider_act(ui, s, "confirm-add", "openrouter"); provider_act(ui, s, "back", ""); }
        "settings-view" => { sh.set_overlay(ss("settings")); sh.invoke_settings_nav(ss("view")); }
        "rails-hidden" => { sh.set_left_mode(ss("hidden")); sh.set_right_mode(ss("hidden")); }
        "rails-compact" => { sh.set_left_mode(ss("compact")); sh.set_right_mode(ss("compact")); }
        "rails-expanded" => { sh.set_left_mode(ss("expanded")); sh.set_right_mode(ss("expanded")); }
        "slash" => { sh.set_overlay(ss("")); ui.invoke_focus_composer(); ui.invoke_set_draft(ss("/c")); ui.global::<ChatState>().invoke_draft_edited(ss("/c")); }
        "draft" => { ui.invoke_set_draft(ss("Черновик: добавь в отчёт таблицу промахов кэша по дням и регионам")); ui.global::<ChatState>().invoke_draft_edited(ss("Черновик: добавь в отчёт таблицу промахов кэша по дням и регионам")); }
        "confirm-clear" => { ui.global::<ChatState>().invoke_context_action(ss("clear")); }
        "dark" => sh.set_dark(true),
        "light" => sh.set_dark(false),
        "maximize" => { ui.window().set_maximized(true); }
        multi if multi.contains('+') => { for p in multi.split('+') { apply_scene(ui, s, p); } }
        _ => eprintln!("unknown scene {scene}"),
    }
}

fn schedule_self_test(ui: &AppWindow, sh: &Shared) {
    // In-process checks of the application's own state machine (not desktop automation).
    let w = ui.as_weak(); let s = sh.clone();
    slint::Timer::single_shot(Duration::from_millis(500), move || {
        let ui = w.upgrade().unwrap();
        let cs = ui.global::<ChatState>(); let shell = ui.global::<Shell>();
        assert!(ui.get_mascot_frame() >= 0);
        // draft independence
        shell.invoke_tab_select(0); cs.invoke_draft_edited(ss("черновик A"));
        shell.invoke_tab_select(1); cs.invoke_draft_edited(ss("черновик B"));
        shell.invoke_tab_select(0); assert_eq!(s.borrow().tabs[0].draft, "черновик A"); assert_eq!(s.borrow().tabs[1].draft, "черновик B");
        eprintln!("PASS independent drafts per tab");
        // slash catalog follows provider
        cs.invoke_draft_edited(ss("/co")); assert!(cs.get_slash_open()); assert_eq!(cs.get_slash_items().row_data(0).unwrap().id.as_str(), "compact");
        cs.invoke_draft_edited(ss("черновик A")); assert!(!cs.get_slash_open());
        eprintln!("PASS '/' shows the selected CLI catalog");
        // running turn blocks provider change, background work does not
        cs.invoke_submit(ss("проверка хода")); assert_eq!(cs.get_mode().as_str(), "running"); assert!(!cs.get_provider_reason().is_empty());
        cs.invoke_provider_picked(ss("grok")); assert_eq!(s.borrow().tabs[0].provider, "codex");
        eprintln!("PASS active main turn blocks provider change");
        cs.invoke_stop(); assert_eq!(cs.get_mode().as_str(), "stopping");
        let w2 = ui.as_weak(); let s2 = s.clone();
        slint::Timer::single_shot(Duration::from_millis(1300), move || {
            let ui = w2.upgrade().unwrap(); let cs = ui.global::<ChatState>(); let shell = ui.global::<Shell>();
            assert_eq!(cs.get_mode().as_str(), "idle"); assert!(cs.get_provider_reason().is_empty());
            assert!(s2.borrow().tabs[0].feed.iter().any(|f| f.kind == "stopped"));
            eprintln!("PASS Stop requested → confirmed → provider unlocked");
            // emergency terminal: input locked, provider available, other tabs unaffected
            cs.invoke_session_action(ss("terminal")); assert_eq!(cs.get_mode().as_str(), "terminal"); assert!(cs.get_provider_reason().is_empty());
            shell.invoke_tab_select(1); assert_eq!(cs.get_mode().as_str(), "idle"); shell.invoke_tab_select(0);
            cs.invoke_provider_picked(ss("grok")); assert_eq!(cs.get_mode().as_str(), "idle"); assert_eq!(s2.borrow().tabs[0].provider, "grok");
            eprintln!("PASS terminal locks only this tab's input; provider switch unlocks with a new native session");
            // rails independent
            shell.set_left_mode(ss("hidden")); assert_eq!(shell.get_right_mode().as_str(), "expanded");
            shell.set_right_mode(ss("compact")); assert_eq!(shell.get_left_mode().as_str(), "hidden");
            shell.set_right_mode(ss("hidden")); shell.invoke_tab_select(1); assert_eq!(shell.get_left_mode().as_str(), "hidden"); assert_eq!(shell.get_right_mode().as_str(), "hidden");
            shell.set_left_mode(ss("expanded")); shell.set_right_mode(ss("expanded"));
            eprintln!("PASS rails hide/compact independently and survive tab switches");
            // close tab → journal, reopen
            let n = s2.borrow().tabs.len(); shell.invoke_tab_close(1); assert_eq!(s2.borrow().tabs.len(), n - 1); assert!(s2.borrow().closed.iter().any(|t| t.id == 2));
            shell.invoke_nav_open(ss("2")); assert!(s2.borrow().tabs.iter().any(|t| t.id == 2));
            eprintln!("PASS closing a chat tab moves it to the journal; reopening restores it");
            // media without web tab + collection persists
            let ms = ui.global::<MediaState>(); ms.invoke_collect(ss("t1")); ms.invoke_play(ss("t1")); assert!(ms.get_playing());
            assert!(s2.borrow().store.load().lists.get("collection").map(|l| l.iter().any(|r| r[0] == "t1")).unwrap_or(false));
            eprintln!("PASS collection saved to demo home; playback controllable outside the web tab");
            // selection attach does not send
            let before = s2.borrow().tabs.iter().find(|t| t.id == 1).unwrap().feed.len();
            s2.borrow_mut().sel_target = 1; ui.global::<WebState>().invoke_select(1, 0, 40); ui.global::<WebState>().invoke_sel_action(ss("attach"));
            let t1 = s2.borrow().tabs.iter().find(|t| t.id == 1).unwrap().clone();
            assert_eq!(t1.feed.len(), before); assert!(!t1.attachments.is_empty());
            eprintln!("PASS page selection attaches to the chosen session without sending");
            // r2: process is collapsed by default; expanding updates one row in place
            { let ci = s2.borrow().chat_index().unwrap(); let feed = s2.borrow().tabs[ci].feed.clone();
              assert!(feed.iter().filter(|f| f.kind == "process").all(|f| !f.open));
              if let Some(i) = feed.iter().position(|f| f.kind == "process") {
                  ui.global::<ChatState>().invoke_feed_toggle(i as i32);
                  let m = ui.global::<ChatState>().get_feed(); assert_eq!(m.row_count(), feed.len()); assert!(m.row_data(i).unwrap().open);
                  ui.global::<ChatState>().invoke_feed_toggle(i as i32); } }
            eprintln!("PASS process collapsed by default; expand changes only its own row");
            // r2: web chat choice asked once; hide is per tab; new web tabs follow the choice
            { s2.borrow_mut().web_default = None; let ws = ui.global::<WebState>();
              let wi = s2.borrow().tabs.iter().position(|t| t.kind == Kind::Web).unwrap(); shell.invoke_tab_select(wi as i32);
              assert!(ws.get_ask()); ws.invoke_choose(true); assert!(!ws.get_ask()); assert!(ws.get_split());
              ws.invoke_split_toggle(); assert!(!ws.get_split()); assert_eq!(s2.borrow().web_default, Some(true));
              shell.invoke_new_tab(ss("web")); assert!(ws.get_split()); assert!(!ws.get_ask());
              shell.invoke_tab_select(wi as i32); assert!(!ws.get_split()); }
            eprintln!("PASS web: choice asked once, chat hide is per tab, new web tabs follow the choice");
            // r2: providers — natives without model choice, aggregators empty until added
            { s2.borrow_mut().aggs.clear(); sync_providers(&ui, &s2.borrow());
              assert_eq!(shell.get_natives().row_count(), 3); assert_eq!(shell.get_aggregators().row_count(), 0);
              provider_act(&ui, &s2, "open-native", "codex"); assert!(shell.get_sub_rows().iter().all(|r| !r.id.starts_with("model:")));
              provider_act(&ui, &s2, "open-agg", "openrouter"); assert!(shell.get_sub_rows().iter().all(|r| r.id.starts_with("model:openrouter:")));
              provider_act(&ui, &s2, "confirm-add", "openrouter"); assert_eq!(shell.get_aggregators().row_count(), 1);
              provider_act(&ui, &s2, "remove", "openrouter"); assert_eq!(shell.get_aggregators().row_count(), 0); }
            eprintln!("PASS providers: natives have no model list; models only inside an aggregator");
            eprintln!("ALL SELF-TESTS PASSED");
            let _ = slint::quit_event_loop();
        });
    });
}
