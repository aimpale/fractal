//! grokbot r4 binding: the approved static r4 window (r4/ui) drawn over the
//! existing bridge. `main.rs` keeps writing/reading the adapter facade on
//! `AppWindow`; this module projects the facade into the r4 globals and turns
//! r4 callbacks back into facade callbacks. No host logic lives here.
use crate::{AppWindow, ChatState, Choice, ChoiceEntry, DiffRow, EventExample, FeedItem, NavItem, Palette, ProviderRow, SettingRow, Shell, SideState, TabInfo, WorkItem};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

#[derive(Default)]
struct R4 {
    tab_ids: Vec<String>,
    tabs: Vec<TabInfo>,
    nav: Vec<NavItem>,
    journal: Vec<NavItem>,
    feed_src: Option<ModelRc<EventExample>>,
    feed_extra: String,
    feed: Vec<FeedItem>,
    feed_keys: Vec<String>,
    opened: HashSet<String>,
    pushed_draft: Option<String>,
    external_terminal: bool,
    returning: bool,
    statics_done: bool,
    choices: String,
}

thread_local! { static ST: RefCell<R4> = RefCell::new(R4::default()); }

fn ss(s: &str) -> SharedString { s.into() }

fn memory_notice(text: &str) -> String {
    if text.starts_with("Stop сессии") && text.contains("Подтверждение остановки ожидается") {
        return "Запрошена остановка. Ожидается подтверждение исполнителя.".into();
    }
    if !["Правило исправлено", "Правило доступно", "Правило памяти записано"]
        .iter().any(|prefix| text.starts_with(prefix)) {
        return text.to_owned();
    }
    text.split(" · ")
        .filter(|part| !part.trim().starts_with("m-") && !part.trim().starts_with("src-"))
        .collect::<Vec<_>>().join(" · ")
}
fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> { ModelRc::from(Rc::new(VecModel::from(v))) }
fn rows<T: Clone + 'static>(m: ModelRc<T>) -> Vec<T> { m.iter().collect() }

pub fn provider_label(p: &str) -> &'static str {
    match p { "grok" => "Grok", "dsh" => "DeepSeek (dsh)", _ => "Codex" }
}
fn tab_label(p: &str) -> &'static str { match p { "grok" => "Grok", "dsh" => "DeepSeek", _ => "Codex" } }
fn provider_short(p: &str) -> &'static str {
    match p { "grok" => "grok", "dsh" => "deepseek", _ => "codex" }
}

/// Emergency external terminal (r4 "Открыть в терминале (аварийно)").
pub fn set_external_terminal(on: bool) { ST.with(|s| s.borrow_mut().external_terminal = on); }

pub fn toast(ui: &AppWindow, text: &str) {
    let sh = ui.global::<Shell>();
    sh.set_toast_action(ss(""));
    sh.set_toast(ss(text));
    let weak = ui.as_weak();
    let mine = text.to_string();
    slint::Timer::single_shot(std::time::Duration::from_secs(5), move || {
        if let Some(ui) = weak.upgrade() {
            let sh = ui.global::<Shell>();
            if sh.get_toast().as_str() == mine { sh.set_toast(ss("")); }
        }
    });
}

fn choice(e: &ChoiceEntry) -> Choice { Choice { id: e.id.clone(), title: if e.title.is_empty() { e.id.clone() } else { e.title.clone() }, detail: e.detail.clone(), enabled: true } }

/// Facade -> r4 globals. Called after every bridge sync.
pub fn project(ui: &AppWindow) {
    ST.with(|cell| {
        let mut st = cell.borrow_mut();
        let st = &mut *st;
        let cs = ui.global::<ChatState>();
        let sh = ui.global::<Shell>();
        let sd = ui.global::<SideState>();
        let selected = ui.get_selected_session().to_string();
        let provider = ui.get_provider().to_string();
        let plabel = provider_label(&provider);
        let term_in_window = ui.get_terminal_open();
        let terminal = term_in_window || st.external_terminal;

        // ---- tabs (open sessions) ----
        let mut ids = Vec::new();
        let mut tabs = Vec::new();
        for e in ui.get_open_sessions().iter() {
            let id = e.id.to_string();
            tabs.push(TabInfo {
                id: tabs.len() as i32, kind: ss("chat"), provider: ss(tab_label(e.detail.as_str())),
                title: if e.title.is_empty() { ss("Новая беседа") } else { e.title.clone() },
                note: ss(if id == selected && terminal { "терминал" } else { "" }),
            });
            ids.push(id);
        }
        if ui.get_has_session() && !selected.is_empty() && !ids.contains(&selected) {
            let t = ui.get_session_title();
            tabs.push(TabInfo { id: tabs.len() as i32, kind: ss("chat"), provider: ss(tab_label(&provider)),
                title: if t.is_empty() { ss("Новая беседа") } else { t }, note: ss("") });
            ids.push(selected.clone());
        }
        if tabs != st.tabs { sh.set_tabs(model(tabs.clone())); st.tabs = tabs; }
        st.tab_ids = ids.clone();
        let active = ids.iter().position(|i| *i == selected).unwrap_or(0) as i32;
        if sh.get_active() != active { sh.set_active(active); }
        if sh.get_active_kind().as_str() != "chat" { sh.set_active_kind(ss("chat")); }

        // ---- navigation + journal ----
        let open: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut nav: Vec<NavItem> = Vec::new();
        let mut journal: Vec<NavItem> = Vec::new();
        let mut group = String::from("без проекта");
        for e in ui.get_navigation_entries().iter() {
            if e.kind.as_str() == "project" {
                group = if e.id.is_empty() { "без проекта".into() } else { e.title.to_string() };
                let head = NavItem { id: ss(""), title: ss(&group.to_uppercase()), detail: ss(""), kind: ss("group"), active: false, state: ss("") };
                nav.push(head.clone()); journal.push(head);
                continue;
            }
            if e.kind.as_str() != "session" { continue; }
            let is_open = open.contains(e.id.as_str());
            let p = provider_label(e.detail.as_str());
            let state = if e.terminal_background && e.terminal_alive { "background" } else if e.busy { "running" } else if is_open { "open" } else { "closed" };
            let journal_detail = if e.terminal_background && e.terminal_alive {
                format!("{} · фон · фактически работает", p)
            } else if e.terminal_alive {
                format!("{} · терминал работает", p)
            } else {
                format!("{} · {}", p, group)
            };
            nav.push(NavItem { id: e.id.clone(), title: e.title.clone(),
                detail: ss(&format!("{} · {}", p, if e.terminal_background && e.terminal_alive { "фон · работает" } else if e.busy { "идёт ход" } else if is_open { "открыта" } else { "в журнале" })),
                kind: ss("session"), active: e.id.as_str() == selected, state: ss(state) });
            journal.push(NavItem { id: e.id.clone(), title: e.title.clone(), detail: ss(&journal_detail),
                kind: ss("session"), active: false, state: ss(state) });
        }
        let prune = |v: Vec<NavItem>| -> Vec<NavItem> {
            let mut out: Vec<NavItem> = Vec::new();
            for it in v {
                if it.kind.as_str() == "group" && out.last().is_some_and(|l| l.kind.as_str() == "group") { out.pop(); }
                out.push(it);
            }
            if out.last().is_some_and(|l| l.kind.as_str() == "group") { out.pop(); }
            out
        };
        let nav = prune(nav); let journal = prune(journal);
        if nav != st.nav { sh.set_nav(model(nav.clone())); st.nav = nav; }
        if journal != st.journal { sh.set_journal(model(journal.clone())); st.journal = journal; }
        if sh.get_maximized() != ui.window().is_maximized() { sh.set_maximized(ui.window().is_maximized()); }

        // ---- chat header / composer ----
        let title = ui.get_session_title();
        cs.set_title(if title.is_empty() { ss("Новая беседа") } else { title });
        let project = ui.get_project_name();
        cs.set_subtitle(ss(&if project.is_empty() { format!("Без проекта · {plabel}") } else { format!("Проект {project} · {plabel}") }));
        cs.set_provider_id(ss(provider_short(&provider)));
        cs.set_provider_label(ss(plabel));
        let models = rows(ui.get_available_models());
        let efforts = rows(ui.get_available_efforts());
        let model_id = ui.get_selected_model().to_string();
        let effort_id = ui.get_selected_effort().to_string();
        let sig = format!("{:?}|{:?}|{}|{}|{}|{}", models.iter().map(|m| m.id.to_string()).collect::<Vec<_>>(),
            efforts.iter().map(|m| m.id.to_string()).collect::<Vec<_>>(), model_id, effort_id, ui.get_model_choice_state(), ui.get_effort_choice_state());
        if sig != st.choices {
            st.choices = sig;
            cs.set_providers(model(["codex", "grok", "dsh"].iter().map(|id| Choice { id: ss(provider_short(id)), title: ss(provider_label(id)),
                detail: ss("родной CLI · статус входа неизвестен"), enabled: true }).collect()));
            cs.set_models(model(models.iter().map(choice).collect()));
            cs.set_efforts(model(efforts.iter().map(choice).collect()));
        }
        cs.set_model_id(ss(&model_id));
        cs.set_effort_id(ss(&effort_id));
        let label_of = |list: &[ChoiceEntry], id: &str, state: SharedString, empty: &str| -> SharedString {
            if let Some(e) = list.iter().find(|e| e.id.as_str() == id) { return if e.title.is_empty() { e.id.clone() } else { e.title.clone() }; }
            if !id.is_empty() { return ss(id); }
            if state.as_str() == "ready" { ss(empty) } else { ss(&format!("{empty} · каталог не получен")) }
        };
        cs.set_model_label(label_of(&models, &model_id, ui.get_model_choice_state(), "модель"));
        cs.set_effort_label(label_of(&efforts, &effort_id, ui.get_effort_choice_state(), "усилие"));
        let running = ui.get_session_busy() || ui.get_busy();
        let mode = if terminal { "terminal" } else if ui.get_stopping() { "stopping" } else if running { "running" } else { "idle" };
        cs.set_mode(ss(mode));
        cs.set_provider_reason(ss(if running { "Идёт ход — дождитесь окончания или нажмите «Стоп»" } else if terminal { "Ввод этой вкладки передан терминалу" } else { "" }));
        cs.set_input_reason(ss(if !ui.get_live() { "Нет соединения с host" } else if !ui.get_has_session() { "Откройте сессию из журнала или создайте новую" } else { "" }));
        cs.set_status_label(ss(if terminal { "Терминал" } else { plabel }));
        if !term_in_window { st.returning = false; }
        cs.set_term_inline(term_in_window);
        cs.set_term_returning(st.returning);
        if term_in_window {
            let text = ui.get_terminal_text();
            if cs.get_term_text() != text { cs.set_term_text(text); }
            cs.set_term_status(ui.get_terminal_status());
        }
        let status = ui.get_status();
        cs.set_status_live(ss(&match mode {
            "terminal" if st.external_terminal => format!("та же родная сессия {plabel} продолжается во внешнем терминале (аварийный CLI), без обработки Fractal. Ввод этой вкладки заблокирован."),
            "terminal" if st.returning => "возвращаю управление…".into(),
            "terminal" => format!("родной TUI {plabel} работает в этой вкладке: / и /clear вводятся в нём. Ввод композера заблокирован до «Вернуть управление»."),
            _ if !status.is_empty() => memory_notice(status.as_str()),
            "idle" => if project.is_empty() { "готов · проект не выбран".into() } else { "готов к следующей задаче".into() },
            _ => "идёт ход".into(),
        }));
        cs.set_context(if ui.get_context_known() { ui.get_context() } else { 0.0 });
        cs.set_attachments(model(ui.get_attachments().iter().map(|e| choice(&e)).collect()));
        let natives = rows(ui.get_native_commands());
        let clear = natives.iter().find(|c| c.id.as_str().trim_start_matches('/') == "clear").cloned();
        let compact = natives.iter().find(|c| c.id.as_str().trim_start_matches('/') == "compact").cloned();
        let can = !running && !terminal;
        cs.set_context_items(model(vec![
            Choice { id: ss("compact"), title: ss("Сжать контекст (/compact)"), detail: ss(if compact.is_some() { "Родная команда CLI: сожмёт историю в изложение. Лента остаётся." } else { "Родной /compact этот CLI не объявил." }), enabled: can && compact.is_some() },
            Choice { id: ss("clear"), title: ss("Очистить контекст (/clear)…"), detail: ss(if clear.is_some() { "Родная команда CLI: контекст начнётся заново в этой вкладке. Сессия не удаляется." } else { "Родной /clear этот CLI не объявил — начните новую беседу (Ctrl+T)." }), enabled: can && clear.is_some() },
        ]));
        cs.set_slash_source(ss(match provider.as_str() { "grok" => "grok", "dsh" => "dsh", _ => "codex" }));

        // ---- draft: facade -> composer only when the bridge changed it ----
        let draft = ui.get_draft().to_string();
        if st.pushed_draft.as_deref() != Some(draft.as_str()) {
            st.pushed_draft = Some(draft.clone());
            ui.invoke_set_draft(ss(&draft));
            if !draft.starts_with('/') { cs.set_slash_open(false); }
        }

        // ---- feed ----
        let src = ui.get_live_page1();
        let extra = format!("{}|{}|{}|{}|{}|{}|{}|{}|{:?}", ui.get_correction_mode(), ui.get_correction_available(), ui.get_recovery_note(),
            ui.get_recovery_can_continue(), ui.get_bootstrap_note(), term_in_window, ui.get_has_session(), ui.get_terminal_status(),
            ui.get_permission_options().iter().map(|o| o.id.to_string()).collect::<Vec<_>>());
        let same_src = st.feed_src.as_ref().is_some_and(|m| *m == src);
        if !same_src || extra != st.feed_extra {
            let (items, keys) = build_feed(ui, &src, &st.opened);
            st.feed_src = Some(src); st.feed_extra = extra;
            let empty = !ui.get_has_session() || items.iter().all(|i| i.kind.as_str() == "system");
            cs.set_empty(empty);
            if items != st.feed { cs.set_feed(model(items.clone())); st.feed = items; }
            st.feed_keys = keys;
        }

        // ---- right rail: assistant + background work ----
        sh.set_assistant_label(ss(""));
        sd.set_works(model(ui.get_activity().iter().map(|a| WorkItem { id: a.id.clone(), title: a.title.clone(), provider: a.detail.clone(), state: ss(""), mode: ss("") }).collect()));
        sh.set_memory_detail(ss(&[ui.get_effective_line().to_string(), ui.get_instruction_line().to_string()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("\n")));

        // ---- settings (static honest rows) ----
        if !st.statics_done {
            st.statics_done = true;
            sh.set_delete_available(false);
            sh.set_settings(model(settings_rows(sh.get_motion())));
            sh.set_natives(model(["codex", "grok", "dsh"].iter().map(|id| ProviderRow { id: ss(provider_short(id)), title: ss(provider_label(id)),
                detail: ss(&format!("{} · родной CLI", match *id { "grok" => "grok", "dsh" => "dsh", _ => "codex" })), state: ss(""), status: ss("статус неизвестен") }).collect()));
            sh.set_aggregators(model(Vec::new()));
            sh.set_agg_candidates(model(Vec::new()));
        }
    });
}

fn settings_rows(motion: bool) -> Vec<SettingRow> {
    let row = |id: &str, sec: &str, g: &str, t: &str, d: &str, on: bool, en: bool| SettingRow { id: ss(id), section: ss(sec), group: ss(g), title: ss(t), detail: ss(d), on, enabled: en };
    vec![
        row("motion", "view", "ВИД", "Движение: зерно, море и маскот", "Ctrl+M. При выключении всё замирает, текст не меняется.", motion, true),
        row("assistant-none", "assistant", "АССИСТЕНТ · НЕЗАВИСИМ ОТ ИСПОЛНИТЕЛЯ ВКЛАДКИ", "Ассистент не подключён к backend", "Выбор ассистента появится, когда host объявит его. Сессии работают без него.", false, false),
        row("memory-on", "memory", "ПАМЯТЬ", "Память работает в фоне", "Fractal сам учитывает относящееся и сам забывает устаревшее. Поправка правила — обычной репликой из карточки в ленте.", true, false),
        row("diag-refresh", "diag", "ДИАГНОСТИКА", "Обновить каталог моделей", "@button", false, true),
    ]
}

fn sign_rows(lines: &ModelRc<crate::DiffLine>) -> (Vec<DiffRow>, i32, i32) {
    let (mut adds, mut dels, mut o, mut n) = (0, 0, 0, 0);
    let rows = lines.iter().map(|l| {
        if l.added { adds += 1; n += 1; DiffRow { sign: ss("+"), text: l.text.clone(), old: 0, new: n } }
        else { dels += 1; o += 1; DiffRow { sign: ss("-"), text: l.text.clone(), old: o, new: 0 } }
    }).collect();
    (rows, adds, dels)
}

fn item(kind: &str, title: &str, body: &str, meta: &str) -> FeedItem {
    FeedItem { kind: ss(kind), title: ss(title), body: ss(body), meta: ss(meta), open: false, lines: model(Vec::new()),
        action: ss(""), link: ss(""), adds: 0, dels: 0, options: model(Vec::new()) }
}

fn build_feed(ui: &AppWindow, src: &ModelRc<EventExample>, opened: &HashSet<String>) -> (Vec<FeedItem>, Vec<String>) {
    let mut out: Vec<FeedItem> = Vec::new();
    let mut keys: Vec<String> = Vec::new();
    let push = |out: &mut Vec<FeedItem>, keys: &mut Vec<String>, it: FeedItem, key: String| { out.push(it); keys.push(key); };
    let mut need_head = true;
    let cs = ui.global::<ChatState>();
    let head_meta = format!("{} · {}", cs.get_model_label(), cs.get_effort_label());
    for (n, e) in src.iter().enumerate() {
        match e.kind.as_str() {
            "user" => { push(&mut out, &mut keys, item("user", "", &e.body, &e.title), String::new()); need_head = true; }
            "text" => {
                if need_head { push(&mut out, &mut keys, item("turn-head", &e.title.to_uppercase(), "", &head_meta), String::new()); need_head = false; }
                push(&mut out, &mut keys, item("answer", "", &e.body, ""), String::new());
            }
            "reasoning" => {
                if need_head { push(&mut out, &mut keys, item("turn-head", &tab_label(&ui.get_provider()).to_uppercase(), "", &head_meta), String::new()); need_head = false; }
                let key = format!("p{n}");
                let mut it = item("process", &e.title, &e.body, ""); it.open = opened.contains(&key);
                push(&mut out, &mut keys, it, key);
            }
            "tools" => {
                for t in e.tools.iter() {
                    if t.changes.row_count() > 0 {
                        // Coloured diff only from structured evidence.
                        let (lines, adds, dels) = sign_rows(&t.changes);
                        let mut it = item("diff", &t.path, "", ""); it.lines = model(lines); it.adds = adds; it.dels = dels;
                        push(&mut out, &mut keys, it, format!("d{}", t.call_id));
                    } else {
                        push(&mut out, &mut keys, item("tool", &t.name, &format!("{}{}{}", t.path, if t.path.is_empty() { "" } else { " · " }, t.state_label), ""), String::new());
                    }
                }
            }
            "permission" => {
                let mut it = item("permission", &e.title, &e.body, "");
                it.options = model(ui.get_permission_options().iter().map(|o| choice(&o)).collect());
                push(&mut out, &mut keys, it, String::new());
            }
            "work" => {
                let w = &e.work;
                let meta = match w.stage.as_str() { "result" | "native-accepted" | "output-observed" => "готово", s if s.contains("fail") || s.contains("error") => "ошибка", _ => "в работе" };
                let mut it = item("delegation", &w.executor, &format!("{} · {}", w.subject, w.stage_label), meta);
                it.action = ss(if e.expanded { "свернуть" } else { "подробнее" }); it.link = w.key.clone();
                push(&mut out, &mut keys, it, String::new());
            }
            "interrupted" => push(&mut out, &mut keys, item("stopped", &e.title, "", ""), String::new()),
            "notice" | "quota" | "auth" => push(&mut out, &mut keys, item("notice", &memory_notice(e.title.as_str()), &memory_notice(e.body.as_str()), ""), String::new()),
            _ => push(&mut out, &mut keys, item("system", &memory_notice(e.title.as_str()), "", ""), String::new()),
        }
    }
    let mut notice = |title: &str, body: &str, action: &str, link: &str| {
        let mut it = item("notice", title, body, ""); it.action = ss(action); it.link = ss(link);
        out.push(it); keys.push(String::new());
    };
    if !ui.get_bootstrap_note().is_empty() { notice(&ui.get_bootstrap_note(), "", "", ""); }
    if !ui.get_recovery_note().is_empty() {
        notice(&ui.get_recovery_note(), "", if ui.get_recovery_can_continue() { ui.get_recovery_action().as_str().to_owned() } else { String::new() }.as_str(), "continue");
    }
    if ui.get_correction_mode() {
        notice("Режим поправки", "Следующая обычная реплика исправит последнее правило памяти.", "Отменить", "cancel-correction");
    } else if ui.get_correction_available() {
        notice("Правило памяти записано", "Если оно неверно, исправьте его обычной репликой.", "Исправить", "correct-rule");
    }
    (out, keys)
}

/// r4 callbacks -> facade callbacks of the existing bridge.
pub fn bind(ui: &AppWindow) {
    use slint::winit_030::WinitWindowAccessor;
    let sh = ui.global::<Shell>();
    let cs = ui.global::<ChatState>();
    let sd = ui.global::<SideState>();
    ui.global::<Palette>().set_phase(1.0);
    sh.set_dark(true);

    { let w = ui.as_weak(); sh.on_window_action(move |a| { if let Some(ui) = w.upgrade() {
        ui.invoke_window_action(match a.as_str() { "min" => 0, "max" => 1, _ => 2 });
        ui.global::<Shell>().set_maximized(ui.window().is_maximized());
    } }); }
    { let w = ui.as_weak(); sh.on_drag(move || { if let Some(ui) = w.upgrade() { ui.window().with_winit_window(|ww| { let _ = ww.drag_window(); }); } }); }
    { let w = ui.as_weak(); sh.on_resize(move |d| { if let Some(ui) = w.upgrade() {
        use slint::winit_030::winit::window::ResizeDirection as R;
        let dir = match d.as_str() { "n" => R::North, "s" => R::South, "e" => R::East, "w" => R::West, "ne" => R::NorthEast, "nw" => R::NorthWest, "se" => R::SouthEast, "sw" => R::SouthWest, _ => return };
        ui.window().with_winit_window(|ww| { let _ = ww.drag_resize_window(dir); });
    } }); }
    { let w = ui.as_weak(); sh.on_tab_select(move |i| { if let Some(ui) = w.upgrade() {
        let id = ST.with(|s| s.borrow().tab_ids.get(i as usize).cloned());
        if let Some(id) = id { ui.invoke_session_picked(ss(&id)); }
    } }); }
    { let w = ui.as_weak(); sh.on_tab_close(move |i| { if let Some(ui) = w.upgrade() {
        let id = ST.with(|s| s.borrow().tab_ids.get(i as usize).cloned());
        if let Some(id) = id { ui.invoke_session_close(ss(&id)); }
    } }); }
    { let w = ui.as_weak(); sh.on_new_tab(move |kind| { if let Some(ui) = w.upgrade() {
        if kind.as_str() == "chat" { ui.invoke_new_session(); } else { toast(&ui, "Вкладки браузера и медиа не подключены к backend в этой сдаче"); }
    } }); }
    { let w = ui.as_weak(); sh.on_nav_open(move |id| { if let Some(ui) = w.upgrade() { if !id.is_empty() { ui.invoke_navigation_picked(ss("session"), id); } } }); }
    { let w = ui.as_weak(); sh.on_journal_refresh(move || { if let Some(ui) = w.upgrade() { ui.invoke_journal_refresh(); } }); }
    { let w = ui.as_weak(); sh.on_journal_action(move |id, act| { if let Some(ui) = w.upgrade() {
        match act.as_str() {
            "open" => { ui.global::<Shell>().set_overlay(ss("")); ui.invoke_navigation_picked(ss("session"), id); }
            "return" | "finish" => { ui.invoke_journal_terminal(id, act); }
            _ => toast(&ui, "Удаление беседы недоступно: в backend нет операции session.delete (запрос у Sol)"),
        }
    } }); }
    { let w = ui.as_weak(); sh.on_setting_toggled(move |id, on| { if let Some(ui) = w.upgrade() {
        match id.as_str() {
            "motion" => { let sh = ui.global::<Shell>(); sh.set_motion(on); ui.set_motion(on); sh.set_settings(model(settings_rows(on))); }
            "diag-refresh" => ui.invoke_refresh_catalogue(),
            _ => {}
        }
    } }); }
    { let w = ui.as_weak(); sh.on_provider_act(move |act, id| { if let Some(ui) = w.upgrade() {
        let sh = ui.global::<Shell>();
        match act.as_str() {
            "open-native" => {
                sh.set_sub_title(ss(provider_label(match id.as_str() { "deepseek" => "dsh", x => x })));
                sh.set_sub_detail(ss("Родной CLI. Модели и усилие приходят из его фактического каталога."));
                sh.set_sub_state(ss("")); sh.set_sub_status(ss("статус входа неизвестен — host не сообщает (запрос provider.status у Sol)"));
                sh.set_sub_path(ss(match id.as_str() { "grok" => "grok", "deepseek" => "dsh", _ => "codex" })); sh.set_sub_payer(ss(""));
                sh.set_sub_rows(model(Vec::new()));
                sh.set_settings_sub(ss(&format!("native:{id}")));
            }
            "back" => sh.set_settings_sub(ss("")),
            _ => toast(&ui, "Это действие поставщика не подключено к backend в этой сдаче"),
        }
    } }); }
    { let w = ui.as_weak(); sh.on_settings_nav(move |sec| { if let Some(ui) = w.upgrade() { let sh = ui.global::<Shell>(); sh.set_settings_section(sec); sh.set_settings_sub(ss("")); } }); }
    { let w = ui.as_weak(); sh.on_confirm_result(move |ok| { if let Some(ui) = w.upgrade() {
        let sh = ui.global::<Shell>(); let kind = sh.get_confirm_kind(); sh.set_confirm_kind(ss(""));
        if ok && kind.as_str() == "clear" { ui.invoke_native_insert(ss("clear")); }
    } }); }
    sh.on_toast_act(|| {});

    // ---- chat ----
    { let w = ui.as_weak(); cs.on_submit(move |t| { if let Some(ui) = w.upgrade() {
        ui.set_draft(t.clone()); ST.with(|s| s.borrow_mut().pushed_draft = Some(t.to_string()));
        ui.invoke_submit(t);
    } }); }
    { let w = ui.as_weak(); cs.on_stop(move || { if let Some(ui) = w.upgrade() { ui.invoke_stop(); } }); }
    { let w = ui.as_weak(); cs.on_draft_edited(move |t| { if let Some(ui) = w.upgrade() {
        if t.as_str() == "/" {
            let cs = ui.global::<ChatState>();
            cs.set_slash_open(false);
            ST.with(|s| s.borrow_mut().pushed_draft = Some(String::new()));
            ui.set_draft(ss("")); ui.invoke_draft_changed(ss("")); ui.invoke_set_draft(ss(""));
            if !ui.get_terminal_open() { ui.invoke_submit(ss("/")); }
            return;
        }
        ST.with(|s| s.borrow_mut().pushed_draft = Some(t.to_string()));
        ui.set_draft(t.clone());
        ui.invoke_draft_changed(t.clone());
        let cs = ui.global::<ChatState>();
        let head = t.as_str();
        if head.starts_with('/') && !head.contains(char::is_whitespace) {
            let q = head.trim_start_matches('/');
            let mut items: Vec<Choice> = Vec::new();
            if "tui".starts_with(q) || q.is_empty() {
                items.push(Choice { id: ss("fractal:tui"), title: ss("/ в родном TUI"), detail: ss("Открыть настоящий TUI исполнителя в этой вкладке: его меню / и /clear"), enabled: true });
            }
            let native: Vec<Choice> = ui.get_native_commands().iter().filter(|c| c.id.as_str().trim_start_matches('/').starts_with(q)).map(|c| choice(&c)).collect();
            items.extend(native);
            let open = !items.is_empty();
            cs.set_slash_items(model(items)); cs.set_slash_cursor(0); cs.set_slash_open(open);
        } else if cs.get_slash_open() { cs.set_slash_open(false); }
    } }); }
    { let w = ui.as_weak(); cs.on_slash_pick(move |id| { if let Some(ui) = w.upgrade() {
        ui.global::<ChatState>().set_slash_open(false);
        if id.as_str() == "fractal:tui" {
            ST.with(|s| s.borrow_mut().pushed_draft = Some(String::new()));
            ui.invoke_draft_changed(ss("")); ui.set_draft(ss(""));
            ui.invoke_set_draft(ss(""));
            if !ui.get_terminal_open() { ui.invoke_submit(ss("/")); }
            return;
        }
        ui.invoke_native_insert(id); ui.invoke_focus_composer();
    } }); }
    { let w = ui.as_weak(); cs.on_provider_picked(move |id| { if let Some(ui) = w.upgrade() {
        ui.invoke_provider_picked(ss(match id.as_str() { "deepseek" => "dsh", x => x }));
    } }); }
    { let w = ui.as_weak(); cs.on_model_picked(move |id| { if let Some(ui) = w.upgrade() { ui.invoke_model_picked(id); } }); }
    { let w = ui.as_weak(); cs.on_effort_picked(move |id| { if let Some(ui) = w.upgrade() { ui.invoke_effort_picked(id); } }); }
    { let w = ui.as_weak(); cs.on_attach(move || { if let Some(ui) = w.upgrade() {
        ui.invoke_pick_attachment();
    } }); }
    { let w = ui.as_weak(); cs.on_attach_remove(move |id| { if let Some(ui) = w.upgrade() { ui.invoke_attach_remove(id); } }); }
    { let w = ui.as_weak(); cs.on_context_action(move |id| { if let Some(ui) = w.upgrade() {
        match id.as_str() {
            "compact" => ui.invoke_native_insert(ss("compact")),
            "clear" => {
                let sh = ui.global::<Shell>();
                sh.set_confirm_title(ss("Очистить контекст CLI?")); sh.set_confirm_body(ss("Родной /clear: контекст начнётся заново в этой вкладке. Сессия и лента не удаляются."));
                sh.set_confirm_ok(ss("Очистить")); sh.set_confirm_kind(ss("clear"));
            }
            _ => {}
        }
    } }); }
    { let w = ui.as_weak(); cs.on_session_action(move |id| { if let Some(ui) = w.upgrade() {
        match id.as_str() {
            "terminal" => ui.invoke_terminal_emergency(),
            "tui" => ui.invoke_terminal_open_native(),
            "reclaim" => {
                if ui.get_terminal_open() { ST.with(|s| s.borrow_mut().returning = true); project(&ui); }
                ui.invoke_terminal_reclaim();
            }
            "journal" => ui.global::<Shell>().set_overlay(ss("journal")),
            "close" => { let id = ui.get_selected_session(); if !id.is_empty() { ui.invoke_session_close(id); } }
            "rename" | "move" => toast(&ui, "Переименование и перенос беседы не подключены к backend в этой сдаче"),
            _ => {}
        }
    } }); }
    { let w = ui.as_weak(); cs.on_feed_toggle(move |i| { if let Some(ui) = w.upgrade() {
        let key = ST.with(|s| s.borrow().feed_keys.get(i as usize).cloned().unwrap_or_default());
        if key.is_empty() { return; }
        ST.with(|s| { let mut s = s.borrow_mut(); if !s.opened.remove(&key) { s.opened.insert(key.clone()); } s.feed_src = None; });
        let cs = ui.global::<ChatState>();
        if let Some(mut it) = cs.get_feed().row_data(i as usize) { it.open = !it.open; cs.get_feed().set_row_data(i as usize, it.clone()); ST.with(|s| { if let Some(x) = s.borrow_mut().feed.get_mut(i as usize) { *x = it; } }); }
    } }); }
    { let w = ui.as_weak(); cs.on_feed_act(move |act, r| { if let Some(ui) = w.upgrade() {
        match act.as_str() {
            "permission" => ui.invoke_permission_option(r),
            "work" => {
                let key = format!("w{r}");
                let expand = ST.with(|s| { let mut s = s.borrow_mut(); s.feed_src = None; if s.opened.remove(&key) { false } else { s.opened.insert(key); true } });
                ui.invoke_work_disclosure_changed(r, expand);
            }
            "correct-rule" => ui.invoke_correct_rule(),
            "cancel-correction" => ui.invoke_cancel_correction(),
            "continue" => ui.invoke_continue_session(),
            "terminal-close" => ui.invoke_terminal_close(),
            _ => {}
        }
    } }); }
    { let w = ui.as_weak(); cs.on_configure_models(move || { if let Some(ui) = w.upgrade() {
        let sh = ui.global::<Shell>(); sh.set_overlay(ss("settings")); sh.set_settings_section(ss("providers")); sh.set_settings_sub(ss(""));
    } }); }

    { let w = ui.as_weak(); cs.on_term_input(move |t| { if let Some(ui) = w.upgrade() { ui.invoke_terminal_send(t); } }); }
    { let w = ui.as_weak(); cs.on_term_raw(move |t| { if let Some(ui) = w.upgrade() { ui.invoke_terminal_raw(t); } }); }
    { let w = ui.as_weak(); cs.on_terminal_key(move |t, ctrl, alt, shift, meta| { if let Some(ui) = w.upgrade() { ui.invoke_terminal_key(t, ctrl, alt, shift, meta); } }); }
    { let w = ui.as_weak(); cs.on_term_enter(move || { if let Some(ui) = w.upgrade() { ui.invoke_terminal_enter(); } }); }
    { let w = ui.as_weak(); cs.on_terminal_background(move || { if let Some(ui) = w.upgrade() { ui.invoke_terminal_background(); } }); }

    // ---- right rail ----
    { let w = ui.as_weak(); sd.on_open_work(move |id| { if let Some(ui) = w.upgrade() { ui.invoke_activity_picked(id); } }); }
    { let w = ui.as_weak(); sd.on_assistant_send(move |_| { if let Some(ui) = w.upgrade() { toast(&ui, "Ассистент не подключён к backend"); } }); }
}
