//! grokbot: offscreen comparison frames for the r4 window (СИНТЕТИКА).
//! Renders the production AppWindow + src/r4.rs projector with Slint's software
//! renderer into raw RGB files. No desktop window, no host, no CLI, no network:
//! every value below is synthetic scene data written into the adapter facade.
//! Usage: cargo run --release --offline --example r4_frames -- <out-dir>
slint::include_modules!();
// Projection types used by the shared r4 terminal section. The example never
// opens a terminal; this only keeps the same projector compiling offscreen.
#[path = "../src/terminal.rs"]
mod terminal;
#[path = "../src/r4.rs"]
mod r4;

use slint::platform::software_renderer::MinimalSoftwareWindow;
use slint::platform::{Platform, WindowAdapter, WindowEvent, PointerEventButton};
use slint::{ComponentHandle, LogicalPosition, ModelRc, PhysicalSize, VecModel};
use std::rc::Rc;

struct Headless { window: Rc<MinimalSoftwareWindow>, start: std::time::Instant }
impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> { Ok(self.window.clone()) }
    fn duration_since_start(&self) -> std::time::Duration { self.start.elapsed() }
}

fn m<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> { ModelRc::from(Rc::new(VecModel::from(v))) }
fn ev(kind: &str, title: &str, body: &str) -> EventExample { EventExample { kind: kind.into(), title: title.into(), body: body.into(), ..Default::default() } }
fn ce(id: &str, title: &str, detail: &str) -> ChoiceEntry { ChoiceEntry { id: id.into(), title: title.into(), detail: detail.into() } }
fn nav(id: &str, title: &str, detail: &str, kind: &str, busy: bool) -> NavigationEntry {
    NavigationEntry { id: id.into(), title: title.into(), detail: detail.into(), kind: kind.into(), depth: if kind == "project" { 0 } else { 1 }, expanded: true, busy, terminal_alive: false, terminal_background: false }
}

fn base(ui: &AppWindow) {
    ui.set_live(true); ui.set_connected(true); ui.set_has_session(true);
    ui.set_provider("codex".into());
    ui.set_session_title("Луна в палитре моря".into());
    ui.set_project_name("fractal".into());
    ui.set_selected_session("s1".into());
    ui.set_open_sessions(m(vec![ce("s1", "Луна в палитре моря", "codex"), ce("s2", "отчёт по кэшу", "grok")]));
    ui.set_navigation_entries(m(vec![
        nav("", "Без проекта", "", "project", false), nav("s2", "отчёт по кэшу", "grok", "session", false),
        nav("p1", "fractal", "", "project", false), nav("s1", "Луна в палитре моря", "codex", "session", false),
        nav("s3", "разбор логов сборки", "dsh", "session", false), nav("s4", "ремонт индекса поиска по сессиям", "codex", "session", false),
    ]));
    ui.set_available_models(m(vec![ce("gpt-5.1-codex", "gpt-5.1-codex", "синтетика"), ce("gpt-5.1", "gpt-5.1", "синтетика")]));
    ui.set_available_efforts(m(vec![ce("medium", "среднее", ""), ce("high", "высокое", "")]));
    ui.set_selected_model("gpt-5.1-codex".into()); ui.set_selected_effort("high".into());
    ui.set_model_choice_state("ready".into()); ui.set_effort_choice_state("ready".into());
    ui.set_native_commands(m(vec![ce("/clear", "/clear", "начать контекст заново"), ce("/compact", "/compact", "сжать историю"), ce("/model", "/model", "выбрать модель"), ce("/status", "/status", "состояние сессии")]));
    ui.set_context(38.0); ui.set_context_known(true);
    ui.set_session_busy(false); ui.set_busy(false); ui.set_stopping(false); ui.set_status("".into());
    ui.set_terminal_open(false); ui.set_terminal_text("".into()); ui.set_terminal_status("".into());
    ui.set_permission_options(m(vec![]));
    ui.set_draft("".into());
    let sh = ui.global::<Shell>(); sh.set_overlay("".into()); sh.set_settings_sub("".into());
    ui.global::<ChatState>().set_slash_open(false);
}

fn main_feed(extra: Vec<EventExample>) -> ModelRc<EventExample> {
    let mut diff = ToolExample { name: "apply_patch".into(), path: "view / palette.slint".into(), state_label: "готово".into(), ..Default::default() };
    diff.changes = m(vec![
        DiffLine { text: "background: #10080C;".into(), added: false }, DiffLine { text: "foreground: #F5E8D4;".into(), added: false },
        DiffLine { text: "background: #E6EAF0;".into(), added: true }, DiffLine { text: "foreground: #1A2030;".into(), added: true },
    ]);
    let mut tools = ev("tools", "", ""); tools.tools = m(vec![ToolExample { name: "codex:".into(), path: "правка view/palette.slint".into(), state_label: "готово".into(), ..Default::default() }, diff]);
    let mut w1 = ev("work", "", ""); w1.work = WorkExample { key: "w1".into(), executor: "DeepSeek (официальный)".into(), subject: "Проверка контраста".into(), stage: "running".into(), stage_label: "выполняется".into(), ..Default::default() };
    let mut w2 = ev("work", "", ""); w2.work = WorkExample { key: "w2".into(), executor: "Codex".into(), subject: "Сводка палитры".into(), stage: "result".into(), stage_label: "готово".into(), ..Default::default() };
    let mut v = vec![
        ev("user", "вы · 08:34", "Светлая тема, заметное зерно и спокойное море. Сохрани воздух и читаемость."),
        ev("reasoning", "процесс · 2 шага", "Фон и текст сейчас из разных палитр; оставлю серебряный фон и тёмный текст, море не трогаю."),
        ev("text", "CODEX", "Оставил воздух. Зерно дышит, море остаётся у нижнего края. Серебряный фон и тёмный текст собраны в одну спокойную поверхность."),
        tools,
        ev("text", "CODEX", "Проверку контраста передал в фоновую сессию DeepSeek — её можно открыть справа, основной черновик не трогаю."),
        w1, w2,
    ];
    v.extend(extra);
    m(v)
}

fn render(ui: &AppWindow, win: &MinimalSoftwareWindow, w: u32, h: u32, out: &std::path::Path, name: &str) {
    win.set_size(PhysicalSize::new(w, h));
    // let open/fade animations (popups, overlays: Motion.base) settle before the capture
    for _ in 0..6 { slint::platform::update_timers_and_animations(); win.request_redraw(); let mut px = vec![slint::Rgb8Pixel::default(); (w * h) as usize]; win.draw_if_needed(|r| { r.render(&mut px, w as usize); }); std::thread::sleep(std::time::Duration::from_millis(120)); }
    for _ in 0..3 { slint::platform::update_timers_and_animations(); win.request_redraw(); let mut px = vec![slint::Rgb8Pixel::default(); (w * h) as usize]; win.draw_if_needed(|r| { r.render(&mut px, w as usize); }); }
    let mut px = vec![slint::Rgb8Pixel::default(); (w * h) as usize];
    ui.window().request_redraw();
    win.draw_if_needed(|r| { r.render(&mut px, w as usize); });
    let bytes: Vec<u8> = px.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    std::fs::write(out.join(format!("{name}.{w}x{h}.rgb")), bytes).unwrap();
    eprintln!("frame {name} {w}x{h}");
}

fn click(win: &MinimalSoftwareWindow, x: f32, y: f32) {
    let p = LogicalPosition::new(x, y);
    win.dispatch_event(WindowEvent::PointerMoved { position: p });
    win.dispatch_event(WindowEvent::PointerPressed { position: p, button: PointerEventButton::Left });
    win.dispatch_event(WindowEvent::PointerReleased { position: p, button: PointerEventButton::Left });
    slint::platform::update_timers_and_animations();
}

fn main() {
    let out = std::path::PathBuf::from(std::env::args().nth(1).expect("out dir"));
    std::fs::create_dir_all(&out).unwrap();
    let win = MinimalSoftwareWindow::new(Default::default());
    slint::platform::set_platform(Box::new(Headless { window: win.clone(), start: std::time::Instant::now() })).unwrap();
    win.set_size(PhysicalSize::new(1440, 900));
    let ui = AppWindow::new().unwrap();
    r4::bind(&ui);
    ui.show().unwrap();
    let (cs, sh) = (ui.global::<ChatState>(), ui.global::<Shell>());

    // 01 main
    base(&ui); ui.set_live_page1(main_feed(vec![])); r4::project(&ui);
    render(&ui, &win, 1440, 900, &out, "01-main-dark");
    // 04/05/07 settings
    sh.set_overlay("settings".into()); sh.invoke_settings_nav("providers".into()); r4::project(&ui);
    render(&ui, &win, 1440, 900, &out, "04-settings-providers-dark");
    sh.invoke_provider_act("open-native".into(), "codex".into());
    render(&ui, &win, 1440, 900, &out, "05-settings-native-dark");
    sh.invoke_settings_nav("view".into());
    render(&ui, &win, 1440, 900, &out, "07-settings-view-dark");
    sh.set_overlay("".into());
    // 10 empty
    base(&ui); ui.set_session_title("".into()); ui.set_project_name("".into());
    ui.set_open_sessions(m(vec![ce("s1", "Луна в палитре моря", "codex"), ce("s5", "", "codex")])); ui.set_selected_session("s5".into());
    ui.set_live_page1(m(vec![ev("meta", "CODEX · новая сессия. Введите задачу или /help.", "")])); r4::project(&ui);
    render(&ui, &win, 1440, 900, &out, "10-empty-logo-dark");
    // 11 running
    base(&ui); ui.set_session_busy(true); ui.set_status("Codex пишет ответ…".into());
    ui.set_live_page1(main_feed(vec![ev("user", "вы · 08:41", "Проверь композер на узком окне и верни выбор модели под строку ввода."), ev("reasoning", "процесс · 2 шага", "…"), ev("text", "CODEX", "▌")])); r4::project(&ui);
    render(&ui, &win, 1440, 900, &out, "11-running-caret-dark");
    // 12 journal
    base(&ui); ui.set_live_page1(main_feed(vec![])); r4::project(&ui); sh.set_overlay("journal".into());
    render(&ui, &win, 1440, 900, &out, "12-journal-dark");
    sh.set_overlay("".into());
    // 13 narrow
    base(&ui); ui.set_live_page1(main_feed(vec![])); r4::project(&ui);
    render(&ui, &win, 900, 760, &out, "13-narrow-dark");
    // --- new scenes (decision for Юрий) ---
    // 14 standard E1 terminal view inside the tab
    base(&ui); ui.set_live_page1(main_feed(vec![])); ui.set_terminal_open(true);
    ui.set_terminal_status("Native TUI · resume · \\\\.\\pipe\\fractal-codex-…(синтетика) · lease terminal".into());
    ui.set_terminal_text(">_ OpenAI Codex (синтетика)\n\n  model: gpt-5.1-codex high    directory: C:\\Users\\admin\\fractal\n\n› Оставил воздух. Зерно дышит, море остаётся у нижнего края.\n\n• Ran apply_patch view/palette.slint\n  └ +2 −2\n\n› /\n  /clear      start a new conversation\n  /compact    summarize conversation\n  /model      choose model and reasoning effort\n  /status     show session configuration\n\n  ⏎ send   ⌃C quit   ↑↓ history".into());
    r4::project(&ui);
    render(&ui, &win, 1440, 900, &out, "14-terminal-inline-dark");
    // 15 session menu with the new item
    base(&ui); ui.set_live_page1(main_feed(vec![])); r4::project(&ui);
    render(&ui, &win, 1440, 900, &out, "15-session-menu-probe");
    let (x, y) = (std::env::var("R4_MENU_X").ok().and_then(|v| v.parse().ok()).unwrap_or(1118.0), std::env::var("R4_MENU_Y").ok().and_then(|v| v.parse().ok()).unwrap_or(76.0));
    click(&win, x, y);
    render(&ui, &win, 1440, 900, &out, "15-session-menu-dark");
    click(&win, 700.0, 450.0);
    // 16 slash menu with "/ в родном TUI"
    base(&ui); ui.set_live_page1(main_feed(vec![])); r4::project(&ui);
    ui.invoke_set_draft("/".into()); cs.invoke_draft_edited("/".into()); r4::project(&ui);
    render(&ui, &win, 1440, 900, &out, "16-slash-menu-dark");
    // 17 permission card
    base(&ui); ui.set_permission_options(m(vec![ce("allow-once", "Разрешить один раз", ""), ce("allow-session", "Разрешить в этой сессии", ""), ce("deny", "Отклонить", "")]));
    ui.set_live_page1(main_feed(vec![ev("permission", "Codex просит запустить команду", "cargo test -p fractal-window\nC:\\Users\\admin\\fractal")])); r4::project(&ui);
    render(&ui, &win, 1440, 900, &out, "17-permission-dark");
    // 18 emergency external CLI (tab locked)
    base(&ui); ui.set_live_page1(main_feed(vec![])); r4::set_external_terminal(Some("Ввод этой вкладки передан внешнему CLI.")); r4::project(&ui);
    render(&ui, &win, 1440, 900, &out, "18-emergency-cli-dark");
    r4::set_external_terminal(None);
}
