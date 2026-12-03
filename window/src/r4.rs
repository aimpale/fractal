//! grokbot r4 binding: the approved static r4 window (r4/ui) drawn over the
//! existing bridge. `main.rs` keeps writing/reading the adapter facade on
//! `AppWindow`; this module projects the facade into the r4 globals and turns
//! r4 callbacks back into facade callbacks. No host logic lives here.
use crate::terminal::{PtyCell, PtyColor, RemoteSnapshot};
use crate::{AppWindow, ChatState, Choice, ChoiceEntry, DiffRow, EventExample, FeedItem, NavItem, Palette, ProviderRow, SettingRow, Shell, SideMsg, SideState, TabInfo, TermSpan, WorkItem};
use slint::{Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};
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
    external_terminal: Option<&'static str>,
    returning: bool,
    statics_done: bool,
    choices: String,
    side_sig: String,
    /// Raw owner-scoped snapshot handed over by the bridge for projection.
    terminal_projection: Option<RemoteSnapshot>,
    /// Snapshot currently shown in the terminal grid (dedupes model rebuilds).
    terminal_displayed: Option<RemoteSnapshot>,
    terminal_mouse_selection: crate::terminal::MouseSelection,
}

thread_local! { static ST: RefCell<R4> = RefCell::new(R4::default()); }

fn ss(s: &str) -> SharedString { s.into() }

/// A context percentage is only displayable when the host reported a known
/// size. Presenting an unknown size as 0 % would be a false empty context;
/// a known 0 / N stays a real 0 %.
pub fn context_projection(known: bool, percent: f32) -> (bool, f32) {
    if known { (true, percent.clamp(0.0, 100.0)) } else { (false, 0.0) }
}

/// Exact receipt line for one turn head. The composer's current selection is
/// deliberately not an input: switching A -> B must not rewrite A's answer.
pub fn turn_head_line(model: &str, effort: &str) -> String {
    match (model.is_empty(), effort.is_empty()) {
        (true, true) => "модель и усилие не получены".into(),
        (true, false) => format!("модель не получена · {effort}"),
        (false, true) => format!("{model} · усилие не получено"),
        (false, false) => format!("{model} · {effort}"),
    }
}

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

fn activity_work(entry: &ChoiceEntry) -> WorkItem {
    let mut parts = entry.detail.split('\u{1f}');
    let provider = parts.next().unwrap_or("");
    let state = parts.next().unwrap_or("");
    let mode = parts.next().unwrap_or("");
    if entry.detail.contains('\u{1f}') {
        WorkItem { id: entry.id.clone(), title: entry.title.clone(), provider: ss(provider), state: ss(state), mode: ss(mode) }
    } else {
        WorkItem { id: entry.id.clone(), title: entry.title.clone(), provider: entry.detail.clone(), state: ss(""), mode: ss("") }
    }
}
fn rows<T: Clone + 'static>(m: ModelRc<T>) -> Vec<T> { m.iter().collect() }

pub fn provider_label(p: &str) -> &'static str {
    match p { "grok" => "Grok", "dsh" => "DeepSeek (dsh)", "mlai" => "ML.AI", _ => "Codex" }
}
fn tab_label(p: &str) -> &'static str { match p { "grok" => "Grok", "dsh" => "DeepSeek", "mlai" => "ML.AI", _ => "Codex" } }
fn provider_short(p: &str) -> &'static str {
    match p { "grok" => "grok", "dsh" => "deepseek", "mlai" => "mlai", _ => "codex" }
}

// Exact alacritty Flags bit positions. The producer sends the original u16
// bitmask; the renderer maps every visible style instead of inventing emphasis.
const FLAG_INVERSE: u16 = 0x0001;
const FLAG_BOLD: u16 = 0x0002;
const FLAG_ITALIC: u16 = 0x0004;
const FLAG_UNDERLINE: u16 = 0x0008;
const FLAG_WIDE_SPACER: u16 = 0x0040;
const FLAG_DIM: u16 = 0x0080;
const FLAG_HIDDEN: u16 = 0x0100;
const FLAG_STRIKEOUT: u16 = 0x0200;
const FLAG_LEADING_SPACER: u16 = 0x0400;
const FLAG_DOUBLE_UNDERLINE: u16 = 0x0800;
const FLAG_UNDERCURL: u16 = 0x1000;
const FLAG_DOTTED_UNDERLINE: u16 = 0x2000;
const FLAG_DASHED_UNDERLINE: u16 = 0x4000;
const FLAG_ALL_UNDERLINES: u16 = FLAG_UNDERLINE | FLAG_DOUBLE_UNDERLINE | FLAG_UNDERCURL
    | FLAG_DOTTED_UNDERLINE | FLAG_DASHED_UNDERLINE;

/// One contiguous row-major run with the same resolved style. A whole ordinary
/// terminal row is usually one run, so a 240x80 screen is a small number of
/// render objects rather than one object per cell. Every cell still contributes
/// its real text and its exact column span.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplaySpan {
    pub row: i32,
    pub column: i32,
    pub cell_count: i32,
    pub text: String,
    pub fg: Color,
    pub bg: Color,
    pub fg_default: bool,
    pub bg_default: bool,
    /// Native reverse video. Slint applies it after resolving default theme
    /// colours, so an inverted default cell is a real highlight, not a no-op.
    pub inverse: bool,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub double_underline: bool,
    pub strikeout: bool,
    pub dim: bool,
    pub hidden: bool,
    pub selected: bool,
    pub underline_color: Color,
    pub underline_color_default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayGrid {
    pub cols: usize,
    pub rows: usize,
    pub spans: Vec<DisplaySpan>,
    pub cursor_line: i32,
    pub cursor_column: i32,
    pub cursor_visible: bool,
    pub cursor_shape: String,
}

#[derive(Clone, Copy, Debug)]
struct ResolvedColor {
    color: Color,
    default: bool,
}

fn default_color() -> ResolvedColor {
    ResolvedColor { color: Color::from_rgb_u8(0, 0, 0), default: true }
}

fn rgb(r: u8, g: u8, b: u8) -> Color { Color::from_rgb_u8(r, g, b) }

fn dim_color(color: Color) -> Color {
    let scale = |value: u8| ((u32::from(value) * 3) / 5).min(255) as u8;
    Color::from_rgb_u8(scale(color.red()), scale(color.green()), scale(color.blue()))
}

fn ansi16(index: u16) -> Color {
    const ANSI: [(u8, u8, u8); 16] = [
        (0, 0, 0), (205, 0, 0), (0, 205, 0), (205, 205, 0),
        (0, 0, 238), (205, 0, 205), (0, 205, 205), (229, 229, 229),
        (127, 127, 127), (255, 0, 0), (0, 255, 0), (255, 255, 0),
        (92, 92, 255), (255, 0, 255), (0, 255, 255), (255, 255, 255),
    ];
    let (r, g, b) = ANSI[usize::from(index & 0x0f)];
    rgb(r, g, b)
}

fn indexed_color(index: u8) -> Color {
    if index < 16 {
        return ansi16(u16::from(index));
    }
    if index < 232 {
        let value = index - 16;
        let steps = [0u8, 95, 135, 175, 215, 255];
        let r = steps[usize::from(value / 36) % 6];
        let g = steps[usize::from((value / 6) % 6)];
        let b = steps[usize::from(value % 6)];
        return rgb(r, g, b);
    }
    let level = 8u8.saturating_add((index - 232).saturating_mul(10));
    rgb(level, level, level)
}

fn resolve_color(color: &PtyColor) -> ResolvedColor {
    match *color {
        PtyColor::Rgb { r, g, b } => ResolvedColor { color: rgb(r, g, b), default: false },
        PtyColor::Indexed { index } => ResolvedColor { color: indexed_color(index), default: false },
        PtyColor::Named { index } => match index {
            // NamedColor::Foreground / Background. The Slint theme owns these,
            // so a theme switch keeps native default text readable.
            256 | 267 => default_color(),
            257 => ResolvedColor { color: rgb(0, 0, 0), default: true },
            258 => ResolvedColor { color: rgb(159, 227, 211), default: false },
            // Dim/bright foreground aliases and dim basic colours.
            259..=266 => ResolvedColor { color: dim_color(ansi16(index - 259)), default: false },
            268 => ResolvedColor { color: dim_color(rgb(230, 241, 240)), default: false },
            0..=255 => ResolvedColor { color: indexed_color(index as u8), default: false },
            _ => default_color(),
        },
    }
}

fn is_wide_spacer(flags: u16) -> bool {
    flags & (FLAG_WIDE_SPACER | FLAG_LEADING_SPACER) != 0
}

fn same_style(a: &DisplaySpan, b: &DisplaySpan) -> bool {
    a.fg == b.fg && a.bg == b.bg
        && a.fg_default == b.fg_default && a.bg_default == b.bg_default
        && a.inverse == b.inverse
        && a.bold == b.bold && a.italic == b.italic
        && a.underline == b.underline && a.double_underline == b.double_underline
        && a.strikeout == b.strikeout && a.dim == b.dim && a.hidden == b.hidden
        && a.selected == b.selected
        && a.underline_color == b.underline_color
        && a.underline_color_default == b.underline_color_default
}

fn cell_span(snapshot: &RemoteSnapshot, row: usize, column: usize, cell: &PtyCell) -> DisplaySpan {
    let flags = cell.flags;
    let inverse = flags & FLAG_INVERSE != 0;
    let fg = resolve_color(&cell.fg);
    let bg = resolve_color(&cell.bg);
    let underline_flag = flags & FLAG_ALL_UNDERLINES != 0;
    let double_underline = flags & FLAG_DOUBLE_UNDERLINE != 0;
    let underline_color = cell.underline_color.as_ref().map(resolve_color);
    let selected = snapshot.selection.as_ref()
        .is_some_and(|selection| crate::terminal::selection_contains(selection, row, column));
    DisplaySpan {
        row: row as i32,
        column: column as i32,
        cell_count: 1,
        text: cell.text.clone(),
        fg: fg.color,
        bg: bg.color,
        fg_default: fg.default,
        bg_default: bg.default,
        inverse,
        bold: flags & FLAG_BOLD != 0,
        italic: flags & FLAG_ITALIC != 0,
        underline: underline_flag && !double_underline,
        double_underline,
        strikeout: flags & FLAG_STRIKEOUT != 0,
        dim: flags & FLAG_DIM != 0,
        hidden: flags & FLAG_HIDDEN != 0,
        selected,
        underline_color: underline_color.map(|color| color.color).unwrap_or(fg.color),
        underline_color_default: underline_color.map(|color| color.default).unwrap_or(fg.default),
    }
}

fn span_is_visible(span: &DisplaySpan) -> bool {
    span.selected || !span.text.is_empty() || !span.bg_default
        || span.underline || span.double_underline || span.strikeout
}

/// Compose the real row-major grid into style runs. This function consumes all
/// cells (including empty, wide-spacer, combining and hidden ones) and never
/// adds a cell that the host did not send.
pub fn compose_spans(snapshot: &RemoteSnapshot) -> Option<Vec<DisplaySpan>> {
    let grid = snapshot.complete_grid()?;
    let mut spans: Vec<DisplaySpan> = Vec::new();
    for row in 0..grid.rows {
        let mut current: Option<DisplaySpan> = None;
        for column in 0..grid.cols {
            let Some(cell) = grid.cell(row, column) else { continue; };
            let mut next = cell_span(snapshot, row, column, cell);
            // A wide character's spacer belongs to the glyph's run even if the
            // spacer reports its own sentinel style. It is not a new symbol.
            if is_wide_spacer(cell.flags) {
                if let Some(span) = current.as_mut().filter(|span| span.column + span.cell_count == column as i32) {
                    span.cell_count += 1;
                    continue;
                }
            }
            if let Some(mut span) = current.take() {
                if span.column + span.cell_count == column as i32 && same_style(&span, &next) {
                    span.cell_count += 1;
                    span.text.push_str(&next.text);
                    current = Some(span);
                    continue;
                }
                if span_is_visible(&span) { spans.push(span); }
            }
            next.cell_count = 1;
            current = Some(next);
        }
        if let Some(span) = current.take() {
            if span_is_visible(&span) { spans.push(span); }
        }
    }
    Some(spans)
}

pub fn display_grid(snapshot: &RemoteSnapshot) -> Option<DisplayGrid> {
    let grid = snapshot.complete_grid()?;
    let (cursor_line, cursor_column, cursor_visible, cursor_shape) = match snapshot.cursor.as_ref() {
        Some(cursor) if snapshot.cursor_visible && cursor.visible && cursor.shape.as_str() != "hidden"
            && (cursor.line as usize) < grid.rows && (cursor.column as usize) < grid.cols =>
        {
            (cursor.line as i32, cursor.column as i32, true, cursor.shape.clone())
        }
        _ => (0, 0, false, String::new()),
    };
    Some(DisplayGrid {
        cols: grid.cols,
        rows: grid.rows,
        spans: compose_spans(snapshot)?,
        cursor_line,
        cursor_column,
        cursor_visible,
        cursor_shape,
    })
}

impl From<DisplaySpan> for TermSpan {
    fn from(span: DisplaySpan) -> Self {
        Self {
            row: span.row,
            column: span.column,
            cell_count: span.cell_count,
            text: span.text.into(),
            fg: span.fg,
            bg: span.bg,
            fg_default: span.fg_default,
            bg_default: span.bg_default,
            inverse: span.inverse,
            bold: span.bold,
            italic: span.italic,
            underline: span.underline,
            double_underline: span.double_underline,
            strikeout: span.strikeout,
            dim: span.dim,
            hidden: span.hidden,
            selected: span.selected,
            underline_color: span.underline_color,
            underline_color_default: span.underline_color_default,
        }
    }
}

/// Bridge -> projection input. Only the active owner of this terminal publishes
/// its snapshot here; a foreign tab's snapshot never reaches the grid.
pub fn set_terminal_projection(snapshot: Option<RemoteSnapshot>) {
    ST.with(|cell| {
        let mut state=cell.borrow_mut();
        state.terminal_mouse_selection.reconcile(snapshot.as_ref());
        state.terminal_projection=snapshot;
    });
}

/// Local selection can only be copied for the same currently bound terminal.
pub fn selected_terminal_text(terminal_id: &str) -> Option<String> {
    ST.with(|cell| {
        let state=cell.borrow();
        let snapshot=state.terminal_projection.as_ref().filter(|snapshot|snapshot.terminal_id==terminal_id)?;
        state.terminal_mouse_selection.text_for(snapshot)
    })
}

fn selected_projection(snapshot: Option<RemoteSnapshot>, selection: &crate::terminal::MouseSelection) -> Option<RemoteSnapshot> {
    snapshot.map(|mut snapshot| {
        if let Some(range)=selection.selection_for(&snapshot) { snapshot.selection=Some(range); }
        snapshot
    })
}

fn apply_terminal_projection(cs: &ChatState, snapshot: Option<&RemoteSnapshot>) {
    if let Some(snapshot) = snapshot {
        if let Some(grid) = display_grid(snapshot) {
            let spans: Vec<TermSpan> = grid.spans.into_iter().map(TermSpan::from).collect();
            cs.set_term_spans(ModelRc::from(Rc::new(VecModel::from(spans))));
            cs.set_term_grid(true);
            cs.set_term_cursor_line(grid.cursor_line);
            cs.set_term_cursor_column(grid.cursor_column);
            cs.set_term_cursor_visible(grid.cursor_visible);
            cs.set_term_cursor_shape(ss(&grid.cursor_shape));
            cs.set_term_cols(grid.cols as i32);
            cs.set_term_rows(grid.rows as i32);
            return;
        }
    }
    cs.set_term_spans(ModelRc::from(Rc::new(VecModel::from(Vec::<TermSpan>::new()))));
    cs.set_term_grid(false);
    cs.set_term_cursor_visible(false);
    cs.set_term_cursor_shape(ss(""));
    cs.set_term_cols(0);
    cs.set_term_rows(0);
}

/// Emergency external terminal (r4 "Открыть в терминале (аварийно)").
pub fn set_external_terminal(status: Option<&'static str>) { ST.with(|s| s.borrow_mut().external_terminal = status); }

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
        let terminal = term_in_window || st.external_terminal.is_some();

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
        // A busy tab whose host delivered a real addressed decision is waiting
        // for this user, not merely "running". The set is built only from the
        // existing projection: an empty request/session never marks a tab.
        let waiting: HashSet<String> = ui.get_waiting_decisions().iter()
            .filter(|d| !d.session.is_empty() && !d.request.is_empty())
            .map(|d| d.session.to_string())
            .collect();
        let open: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let mut nav: Vec<NavItem> = Vec::new();
        let mut journal: Vec<NavItem> = Vec::new();
        let mut group = String::from("без проекта");
        for e in ui.get_navigation_entries().iter() {
            if e.kind.as_str() == "project" {
                group = if e.id.is_empty() { "без проекта".into() } else { e.title.to_string() };
                let head = NavItem { id: ss(""), title: ss(&group.to_uppercase()), detail: ss(""), kind: ss("group"), active: false, state: ss("") };
                if e.id.is_empty() { nav.push(head.clone()); }
                else { nav.push(NavItem { id: e.id.clone(), title: e.title.clone(), detail: ss(""),
                    kind: ss("directory"), active: false, state: ss(if sh.get_overlay().as_str() == "directory"
                        && ui.get_directory_path() == e.id { "info" } else { "" }) }); }
                journal.push(head);
                continue;
            }
            if e.kind.as_str() != "session" { continue; }
            let is_open = open.contains(e.id.as_str());
            let p = provider_label(e.detail.as_str());
            let state = if waiting.contains(e.id.as_str()) { "waiting-user-decision" } else if e.terminal_background && e.terminal_alive { "background" } else if e.busy { "running" } else if is_open { "open" } else { "closed" };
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
        // Exact addressed decisions only. The projection is built from host
        // permissions/recovery capability; this module never invents a question.
        sh.set_decisions(ui.get_waiting_decisions());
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
            cs.set_providers(model(fractal_execution::model::PROVIDERS.iter().map(|id| Choice { id: ss(provider_short(id)), title: ss(provider_label(id)),
                detail: ss("родной CLI · статус входа неизвестен"), enabled: true }).collect()));
            cs.set_models(model(models.iter().map(choice).collect()));
            cs.set_efforts(model(efforts.iter().map(choice).collect()));
        }
        cs.set_model_id(ss(&model_id));
        cs.set_effort_id(ss(&effort_id));
        let label_of = |list: &[ChoiceEntry], id: &str, state: SharedString, empty: &str| -> SharedString {
            if let Some(e) = list.iter().find(|e| e.id.as_str() == id) { return if e.title.is_empty() { e.id.clone() } else { e.title.clone() }; }
            if !id.is_empty() { return ss(id); }
            if provider == "mlai" && list.is_empty() { return ss(&format!("{empty} · из профиля ML.AI")); }
            if provider == "dsh" && list.is_empty() { return ss(&format!("{empty} · из профиля dsh")); }
            if provider == "grok" && list.is_empty() { return ss(&format!("{empty} · из профиля Grok")); }
            if state.as_str() == "ready" { ss(empty) } else { ss(&format!("{empty} · каталог не получен")) }
        };
        cs.set_model_label(label_of(&models, &model_id, ui.get_model_choice_state(), "модель"));
        cs.set_effort_label(label_of(&efforts, &effort_id, ui.get_effort_choice_state(), "усилие"));
        let running = ui.get_session_busy() || ui.get_busy();
        let mode = if terminal { "terminal" } else if ui.get_stopping() { "stopping" } else if running { "running" }
            else if ui.get_provider_switch_pending() { "switching" } else { "idle" };
        cs.set_mode(ss(mode));
        cs.set_provider_reason(ss(if running { "Идёт ход — дождитесь окончания или нажмите «Стоп»" } else if terminal { "Ввод этой вкладки передан терминалу" }
            else if ui.get_provider_switch_pending() { "Дождитесь подтверждения смены исполнителя" } else { "" }));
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
        // ---- terminal projection: only the active owner's real grid ----
        let projected = selected_projection(st.terminal_projection.clone(),&st.terminal_mouse_selection);
        if term_in_window {
            if st.terminal_displayed.as_ref() != projected.as_ref() {
                st.terminal_displayed = projected.clone();
                apply_terminal_projection(&cs, projected.as_ref());
            }
        } else if st.terminal_displayed.is_some() {
            // Keep the snapshot for a tab switch back, but never leak one tab's
            // grid into another tab's view.
            st.terminal_displayed = None;
            apply_terminal_projection(&cs, None);
        }
        let status = ui.get_status();
        // Use the CLI actually attached to the terminal, never the composer's
        // newly selected provider for another tab.
        let attached = ui.get_terminal_provider().to_string();
        // Only a live inline terminal publishes an attached identity. A plain
        // chat tab leaves this empty instead of borrowing the composer choice.
        let attached = if terminal { if attached.is_empty() { plabel.to_string() } else { attached } } else { String::new() };
        cs.set_terminal_provider(ss(&attached));
        let status_attached = if attached.is_empty() { plabel.to_string() } else { attached.clone() };
        let mut live_status = match mode {
            "terminal" if st.external_terminal.is_some() => st.external_terminal.unwrap_or_default().into(),
            "terminal" if st.returning => "возвращаю управление…".into(),
            "terminal" => format!("родной TUI {status_attached} работает в этой вкладке. Команды, клавиши и диалоги {status_attached} доступны в этой вкладке. «Вернуть управление» возвращает ввод в чат."),
            _ if !status.is_empty() => memory_notice(status.as_str()),
            "idle" => if project.is_empty() { "готов · проект не выбран".into() } else { "готов к следующей задаче".into() },
            _ => "идёт ход".into(),
        };
        let preset = ui.get_selected_mode();
        if provider == "dsh" && !terminal && !preset.is_empty() {
            live_status.push_str(&format!(" · Права запуска dsh: {preset}/never"));
        }
        if provider == "mlai" && !terminal { live_status.push_str(" · ML.AI Ask: ответы и чтение"); }
        if provider == "grok" && !terminal { live_status.push_str(" · Grok Plan: правка только файла плана"); }
        cs.set_status_live(ss(&live_status));
        let (context_known, context_percent) = context_projection(ui.get_context_known(), ui.get_context());
        cs.set_context_known(context_known);
        cs.set_context(context_percent);
        cs.set_attachments(model(ui.get_attachments().iter().map(|e| choice(&e)).collect()));
        let natives = rows(ui.get_native_commands());
        let clear = natives.iter().find(|c| c.id.as_str().trim_start_matches('/') == "clear").cloned();
        let compact = natives.iter().find(|c| c.id.as_str().trim_start_matches('/') == "compact").cloned();
        let can = !running && !terminal;
        cs.set_context_items(model(vec![
            Choice { id: ss("compact"), title: ss("Сжать контекст (/compact)"), detail: ss(if compact.is_some() { "Родная команда CLI: сожмёт историю в изложение. Лента остаётся." } else { "Родной /compact этот CLI не объявил." }), enabled: can && compact.is_some() },
            Choice { id: ss("clear"), title: ss("Очистить контекст (/clear)…"), detail: ss(if clear.is_some() { "Родная команда CLI: контекст начнётся заново в этой вкладке. Сессия не удаляется." } else { "Родной /clear этот CLI не объявил — начните новую беседу (Ctrl+T)." }), enabled: can && clear.is_some() },
        ]));
        cs.set_slash_source(ss(match provider.as_str() { "grok" => "grok", "dsh" => "dsh", "mlai" => "mlai", _ => "codex" }));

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
        sd.set_works(model(ui.get_activity().iter().map(|entry| activity_work(&entry)).collect()));
        sd.set_has_more(ui.get_activity_can_more());
        let side_sig = format!(
            "{}|{}|{}|{}|{}|{}|{}",
            ui.get_side_open(), ui.get_side_title(), ui.get_side_meta(), ui.get_side_mode(),
            ui.get_side_body(), ui.get_side_input_enabled(), ui.get_side_input_reason()
        );
        if side_sig != st.side_sig {
            st.side_sig = side_sig;
            // Property updates only. A passive refresh must not move composer focus.
            sd.set_open(ui.get_side_open());
            sd.set_title(ui.get_side_title());
            sd.set_meta(ui.get_side_meta());
            sd.set_mode_label(ui.get_side_mode());
            sd.set_input_enabled(ui.get_side_input_enabled());
            sd.set_input_reason(ui.get_side_input_reason());
            let msgs = if ui.get_side_open() {
                ui.get_side_body().lines().filter(|line| !line.trim().is_empty()).map(|line| SideMsg {
                    author: ss("факт"), body: ss(line), mine: false,
                }).collect()
            } else {
                Vec::new()
            };
            sd.set_msgs(model(msgs));
        }
        sh.set_memory_detail(ss(&[ui.get_effective_line().to_string(), ui.get_instruction_line().to_string()].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join("\n")));

        // ---- settings (static honest rows) ----
        sh.set_release_diagnostics(ui.get_release_diagnostics());
        if !st.statics_done {
            st.statics_done = true;
            sh.set_delete_available(false);
            sh.set_settings(model(settings_rows(sh.get_motion())));
            sh.set_natives(model(fractal_execution::model::PROVIDERS.iter().map(|id| ProviderRow { id: ss(provider_short(id)), title: ss(provider_label(id)),
                detail: ss(&format!("{} · родной CLI", match *id { "grok" => "grok", "dsh" => "dsh", "mlai" => "mlai", _ => "codex" })), state: ss(""), status: ss("статус неизвестен") }).collect()));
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
    for (n, e) in src.iter().enumerate() {
        match e.kind.as_str() {
            "user" => { push(&mut out, &mut keys, item("user", "", &e.body, &e.title), String::new()); need_head = true; }
            "text" => {
                if need_head {
                    // The receipt line travels with the exact turn event. It is
                    // never rebuilt from the composer's current A/B selection.
                    let meta = if e.detail.is_empty() { "модель и усилие не получены".to_string() } else { e.detail.to_string() };
                    push(&mut out, &mut keys, item("turn-head", &e.title.to_uppercase(), "", &meta), String::new()); need_head = false;
                }
                push(&mut out, &mut keys, item("answer", "", &e.body, ""), String::new());
            }
            "reasoning" => {
                if need_head {
                    let meta = if e.detail.is_empty() { "модель и усилие не получены".to_string() } else { e.detail.to_string() };
                    push(&mut out, &mut keys, item("turn-head", &tab_label(&ui.get_provider()).to_uppercase(), "", &meta), String::new()); need_head = false;
                }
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
    let recovery_target = Rc::new(RefCell::new(None::<(SharedString, SharedString)>));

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
        if let Some(id) = id {
            if ui.global::<Shell>().get_overlay().as_str() == "directory" { ui.global::<Shell>().set_overlay(ss("")); }
            ui.invoke_session_picked(ss(&id));
        }
    } }); }
    { let w = ui.as_weak(); sh.on_tab_close(move |i| { if let Some(ui) = w.upgrade() {
        let id = ST.with(|s| s.borrow().tab_ids.get(i as usize).cloned());
        if let Some(id) = id { ui.invoke_session_close(ss(&id)); }
    } }); }
    { let w = ui.as_weak(); sh.on_new_tab(move |kind| { if let Some(ui) = w.upgrade() {
        if kind.as_str() == "chat" {
            if ui.global::<Shell>().get_overlay().as_str() == "directory" { ui.global::<Shell>().set_overlay(ss("")); }
            ui.invoke_new_session();
        } else { toast(&ui, "Вкладки браузера и медиа не подключены к backend в этой сдаче"); }
    } }); }
    { let w = ui.as_weak(); sh.on_nav_open(move |id| { if let Some(ui) = w.upgrade() { if !id.is_empty() {
        if ui.global::<Shell>().get_overlay().as_str() == "directory" { ui.global::<Shell>().set_overlay(ss("")); }
        ui.invoke_navigation_picked(ss("session"), id);
    } } }); }
    { let w = ui.as_weak(); sh.on_folder_info(move |path| { if let Some(ui) = w.upgrade() { ui.invoke_directory_open(path); } }); }
    { let w = ui.as_weak(); sh.on_folder_toggle(move |path| { if let Some(ui) = w.upgrade() { ui.invoke_navigation_toggled(path); } }); }
    { let w = ui.as_weak(); sh.on_journal_refresh(move || { if let Some(ui) = w.upgrade() { ui.invoke_journal_refresh(); } }); }
    { let w = ui.as_weak(); sh.on_decision_action(move |session, request, operation| { if let Some(ui) = w.upgrade() {
        let sh = ui.global::<Shell>();
        if operation.as_str() == "open" {
            sh.set_overlay(ss(""));
            if !session.is_empty() { ui.invoke_session_picked(session.clone()); }
            return;
        }
        // Permission answers are valid only in the exact tab that owns the
        // request. A decision shown from another tab never moves input or
        // answers on that tab's behalf.
        let Some((kind, id)) = operation.split_once(':') else { return; };
        if ui.get_selected_session().as_str() != session.as_str() {
            toast(&ui, "Этот запрос адресован другой вкладке. Здесь он не отвечается; откройте его вкладку.");
            return;
        }
        match kind {
            "permission" => {
                if ui.get_permission_id().as_str() != request.as_str() || ui.get_permission_id().is_empty() {
                    toast(&ui, "Запрос уже не активен: текущий exact request id другой. Ответ не отправлен.");
                    return;
                }
                sh.set_overlay(ss(""));
                ui.invoke_permission_option(ss(id));
            }
            "recovery" => {
                if id != "continue" { return; }
                sh.set_overlay(ss(""));
                ui.invoke_continue_session();
            }
            _ => {}
        }
    } }); }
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
                sh.set_sub_path(ss(match id.as_str() { "grok" => "grok", "deepseek" => "dsh", "mlai" => "mlai", _ => "codex" })); sh.set_sub_payer(ss(""));
                sh.set_sub_rows(model(Vec::new()));
                sh.set_settings_sub(ss(&format!("native:{id}")));
            }
            "back" => sh.set_settings_sub(ss("")),
            _ => toast(&ui, "Это действие поставщика не подключено к backend в этой сдаче"),
        }
    } }); }
    { let w = ui.as_weak(); sh.on_settings_nav(move |sec| { if let Some(ui) = w.upgrade() { let sh = ui.global::<Shell>(); sh.set_settings_section(sec); sh.set_settings_sub(ss("")); } }); }
    { let w = ui.as_weak(); let target = recovery_target.clone();
      sh.on_confirm_result(move |ok| { if let Some(ui) = w.upgrade() {
        let sh = ui.global::<Shell>(); let kind = sh.get_confirm_kind(); sh.set_confirm_kind(ss(""));
        let recovery = target.borrow_mut().take();
        if ok && kind.as_str() == "recover-native" {
            if let Some((session, thread)) = recovery { ui.invoke_restart_native(session, thread); }
        }
        if ok && kind.as_str() == "archive-address" {
            let address = ui.get_archive_address_to_copy();
            if !address.is_empty() { ui.invoke_copy_native_address(address); }
        }
        ui.set_archive_address_to_copy(ss(""));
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
        ST.with(|s| s.borrow_mut().pushed_draft = Some(t.to_string()));
        ui.set_draft(t.clone());
        ui.invoke_draft_changed(t.clone());
        let cs = ui.global::<ChatState>();
        let head = t.as_str();
        if head.starts_with('/') && !head.contains(char::is_whitespace) {
            let q = head.trim_start_matches('/');
            let mut items: Vec<Choice> = Vec::new();
            if "tui".starts_with(q) || q.is_empty() {
                items.push(Choice { id: ss("fractal:tui"), title: ss("/ в родном TUI"), detail: ss("Открыть настоящий TUI исполнителя в этой вкладке: его команды, клавиши, аргументы и диалоги доступны целиком"), enabled: true });
            }
            let native: Vec<Choice> = ui.get_native_commands().iter().filter(|c| c.id.as_str().trim_start_matches('/').starts_with(q)).map(|c| choice(&c)).collect();
            items.extend(native);
            let open = !items.is_empty();
            let initial_cursor = if items.first().is_some_and(|item| item.id == "fractal:tui") && q != "tui" { -1 } else { 0 };
            cs.set_slash_items(model(items));
            cs.set_slash_cursor(initial_cursor);
            cs.set_slash_open(open);
        } else if cs.get_slash_open() { cs.set_slash_open(false); }
    } }); }
    { let w = ui.as_weak(); cs.on_slash_pick(move |id| { if let Some(ui) = w.upgrade() {
        ui.global::<ChatState>().set_slash_open(false);
        if id.as_str() == "fractal:tui" {
            ST.with(|s| s.borrow_mut().pushed_draft = Some(String::new()));
            ui.invoke_draft_changed(ss("")); ui.set_draft(ss(""));
            ui.invoke_set_draft(ss(""));
            if !ui.get_terminal_open() { ui.invoke_terminal_open_native(true); }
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
            "recheck-native" => ui.invoke_recheck_native(),
            "inspect-native-archive" => ui.invoke_inspect_native_archive(),
            "recover-native" => {
                let cs = ui.global::<ChatState>();
                let session = cs.get_missing_native_session();
                let thread = cs.get_missing_native_thread();
                if session.is_empty() || thread.is_empty() { return; }
                recovery_target.replace(Some((session, thread)));
                let sh = ui.global::<Shell>();
                sh.set_confirm_title(ss("Начать новое продолжение Codex?"));
                sh.set_confirm_body(ss("Codex не нашёл прежнюю нативную беседу. История и черновик Fractal останутся в этой вкладке. Для следующего сообщения будет создана новая нативная беседа. Ранее отправленный текст автоматически не повторяется."));
                sh.set_confirm_ok(ss("Начать продолжение"));
                sh.set_confirm_kind(ss("recover-native"));
            }
            "terminal" => ui.invoke_terminal_emergency(),
            "tui" => ui.invoke_terminal_open_native(false),
            "reclaim" => {
                if ui.get_terminal_open() { ST.with(|s| s.borrow_mut().returning = true); project(&ui); }
                ui.invoke_terminal_reclaim();
            }
            "stop" => ui.invoke_stop(),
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
            "issue-proposal" => ui.invoke_decide_proposal(r, "issue".into()),
            "decline-proposal" => ui.invoke_decide_proposal(r, "decline".into()),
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
    { let w = ui.as_weak(); cs.on_terminal_pointer(move |phase,line,column| { if let Some(ui) = w.upgrade() {
        let changed=ST.with(|cell| {
            let mut state=cell.borrow_mut();
            let snapshot=state.terminal_projection.clone();
            state.terminal_mouse_selection.pointer(snapshot.as_ref(),phase,line,column)
        });
        if changed { project(&ui); }
    } }); }
    { let w = ui.as_weak(); cs.on_terminal_key(move |t, ctrl, alt, shift, meta| { if let Some(ui) = w.upgrade() { ui.invoke_terminal_key(t, ctrl, alt, shift, meta); } }); }
    { let w = ui.as_weak(); cs.on_terminal_key_name(move |t, ctrl, alt, shift, meta| { if let Some(ui) = w.upgrade() { ui.invoke_terminal_key_name(t, ctrl, alt, shift, meta); } }); }
    { let w = ui.as_weak(); cs.on_term_enter(move || { if let Some(ui) = w.upgrade() { ui.invoke_terminal_enter(); } }); }
    { let w = ui.as_weak(); cs.on_terminal_background(move || { if let Some(ui) = w.upgrade() { ui.invoke_terminal_background(); } }); }

    // ---- right rail ----
    { let w = ui.as_weak(); sd.on_open_work(move |id| { if let Some(ui) = w.upgrade() { ui.invoke_activity_picked(id); } }); }
    { let w = ui.as_weak(); sd.on_close(move || { if let Some(ui) = w.upgrade() { ui.invoke_activity_close(); } }); }
    { let w = ui.as_weak(); sd.on_more(move || { if let Some(ui) = w.upgrade() { ui.invoke_activity_more(); } }); }
    { let w = ui.as_weak(); sd.on_assistant_send(move |_| { if let Some(ui) = w.upgrade() { toast(&ui, "Ассистент не подключён к backend"); } }); }
}

#[cfg(test)]
mod terminal_projection_tests {
    use super::*;
    use crate::terminal::{PtyCursor, PtySelection};

    fn cell(text: &str, fg: PtyColor, bg: PtyColor, flags: u16) -> PtyCell {
        PtyCell { text: text.into(), fg, bg, flags, underline_color: None }
    }

    fn snapshot() -> RemoteSnapshot {
        let default_fg = PtyColor::Named { index: 256 };
        let default_bg = PtyColor::Named { index: 257 };
        RemoteSnapshot {
            terminal_id: "terminal-real".into(),
            text: "ab你\ne\u{301} x".into(),
            cursor_visible: true,
            finished: false,
            pid: Some(7),
            revision: 4,
            cols: 4,
            rows: 2,
            cells: vec![
                cell("a", default_fg.clone(), default_bg.clone(), 0),
                cell("b", PtyColor::Rgb { r: 10, g: 20, b: 30 }, default_bg.clone(), FLAG_BOLD | FLAG_UNDERLINE),
                cell("你", PtyColor::Rgb { r: 1, g: 2, b: 3 }, PtyColor::Rgb { r: 4, g: 5, b: 6 }, 0x0020 | FLAG_INVERSE),
                cell("", default_fg.clone(), default_bg.clone(), FLAG_WIDE_SPACER),
                cell("e\u{301}", default_fg.clone(), default_bg.clone(), 0),
                cell(" ", default_fg.clone(), default_bg.clone(), 0),
                cell("", default_fg.clone(), default_bg.clone(), 0),
                cell("x", default_fg, default_bg, FLAG_STRIKEOUT),
            ],
            cursor: Some(PtyCursor { line: 1, column: 2, visible: true, shape: "beam".into() }),
            selection: Some(PtySelection { start_line: 0, start_column: 1, end_line: 0, end_column: 1, is_block: false }),
        }
    }

    #[test]
    fn display_projection_consumes_every_real_cell_and_never_pads() {
        let snapshot = snapshot();
        let grid = display_grid(&snapshot).expect("complete real grid");
        assert_eq!((grid.cols, grid.rows), (4, 2));
        // Every one of the eight cells is accounted for, including the wide
        // spacer and empty cells; no cell was synthesized or dropped.
        assert_eq!(grid.spans.iter().map(|span| span.cell_count as usize).sum::<usize>(), 8);
        assert_eq!(grid.spans.iter().map(|span| span.row).max(), Some(1));
        assert!(grid.spans.iter().any(|span| span.text == "a"));
        assert!(grid.spans.iter().any(|span| span.text == "b"));
        assert!(grid.spans.iter().any(|span| span.text == "你"));
        let all_text: String = grid.spans.iter().map(|span| span.text.clone()).collect();
        assert!(all_text.contains("e\u{301}"));
        assert!(all_text.contains('x'));
        let wide = grid.spans.iter().find(|span| span.text == "你").expect("wide span");
        assert_eq!(wide.cell_count, 2, "wide glyph owns its real spacer column");
        let bold = grid.spans.iter().find(|span| span.text == "b").expect("bold span");
        assert!(bold.bold && bold.underline && !bold.double_underline);
        assert_eq!(bold.fg, rgb(10, 20, 30));
        assert!(bold.selected, "the native selection must be shown on its real cell");
        // Inverse is real style, not a fake highlight. The projection keeps the
        // native fg/bg and the inverse flag; Slint applies reverse video after
        // resolving default theme colours.
        assert!(wide.inverse);
        assert_eq!(wide.fg, rgb(1, 2, 3));
        assert_eq!(wide.bg, rgb(4, 5, 6));
        let strike = grid.spans.iter().find(|span| span.text == "x").expect("strike span");
        assert!(strike.strikeout);

        // The common native-menu highlight is inverse video on the default
        // fg/bg. Keep both default sentinels and the inverse flag so the view
        // can swap the theme colours instead of losing the highlight.
        let mut defaults = snapshot;
        defaults.cells[0] = cell("a", PtyColor::Named { index: 256 }, PtyColor::Named { index: 257 }, FLAG_INVERSE);
        let grid = display_grid(&defaults).expect("grid");
        let a = grid.spans.iter().find(|span| span.text == "a").expect("default inverse span");
        assert!(a.inverse && a.fg_default && a.bg_default);
    }

    #[test]
    fn cursor_shape_and_visibility_come_from_the_snapshot() {
        let mut snapshot = snapshot();
        let grid = display_grid(&snapshot).expect("grid");
        assert!(grid.cursor_visible);
        assert_eq!((grid.cursor_line, grid.cursor_column, grid.cursor_shape.as_str()), (1, 2, "beam"));
        snapshot.cursor.as_mut().unwrap().shape = "hollowblock".into();
        let grid = display_grid(&snapshot).expect("grid");
        assert_eq!(grid.cursor_shape, "hollowblock");
        snapshot.cursor_visible = false;
        let grid = display_grid(&snapshot).expect("grid");
        assert!(!grid.cursor_visible);
        snapshot.cursor_visible = true;
        snapshot.cursor.as_mut().unwrap().line = 99;
        let grid = display_grid(&snapshot).expect("grid");
        assert!(!grid.cursor_visible, "an out-of-grid cursor is not invented");
    }

    #[test]
    fn mouse_selection_highlights_real_cells_without_replacing_native_cursor_or_source() {
        let mut source=snapshot();source.selection=None;
        let mut mouse=crate::terminal::MouseSelection::default();
        mouse.pointer(Some(&source),0,0,0);mouse.pointer(Some(&source),2,0,1);
        let selected=selected_projection(Some(source.clone()),&mouse).unwrap();
        let painted=display_grid(&selected).unwrap();
        assert_eq!(painted.spans.iter().filter(|span|span.selected).map(|span|span.cell_count).sum::<i32>(),2);
        assert_eq!(mouse.text_for(&source).as_deref(),Some("ab"));
        assert_eq!(selected.cursor,source.cursor);
        assert_eq!(selected.cells,source.cells);
        assert!(source.selection.is_none());
        mouse.pointer(Some(&source),3,0,0);
        assert_eq!(selected_projection(Some(source.clone()),&mouse),Some(source));
    }

    #[test]
    fn local_copy_resolves_only_the_current_projected_terminal_and_cells() {
        let mut source=snapshot();source.selection=None;
        set_terminal_projection(Some(source.clone()));
        ST.with(|cell| {
            let mut state=cell.borrow_mut();
            state.terminal_mouse_selection.pointer(Some(&source),0,0,0);
            state.terminal_mouse_selection.pointer(Some(&source),2,0,1);
        });
        assert_eq!(selected_terminal_text("terminal-real").as_deref(),Some("ab"));
        assert!(selected_terminal_text("another-terminal").is_none());
        source.cells[1].text="updated".into();
        set_terminal_projection(Some(source));
        assert!(selected_terminal_text("terminal-real").is_none());
        set_terminal_projection(None);
        assert!(selected_terminal_text("terminal-real").is_none());
    }

    #[test]
    fn legacy_text_never_becomes_a_grid_and_all_cell_symbols_survive() {
        let legacy = RemoteSnapshot { terminal_id: "legacy".into(), text: "plain".into(), revision: 1, ..Default::default() };
        assert!(display_grid(&legacy).is_none());
        assert!(compose_spans(&legacy).is_none());
        let snapshot = snapshot();
        let text: String = display_grid(&snapshot).unwrap().spans.iter().map(|span| span.text.clone()).collect();
        assert!(text.contains("a") && text.contains("b") && text.contains("你") && text.contains("e\u{301}") && text.contains("x"));
    }
}

#[cfg(test)]
mod observation_fixture_tests {
    use super::{context_projection, turn_head_line};

    #[test]
    fn unknown_context_is_not_known_zero() {
        assert_eq!(context_projection(false, 0.0), (false, 0.0));
        assert_eq!(context_projection(false, 54.0), (false, 0.0));
        let (known, zero) = context_projection(true, 0.0);
        assert!(known, "a known empty window stays a real known 0 %");
        assert_eq!(zero, 0.0);
        assert_eq!(context_projection(true, 51.5), (true, 51.5));
        assert_eq!(context_projection(true, 140.0), (true, 100.0));
    }

    #[test]
    fn reply_head_uses_its_receipt_not_a_new_composer_selection() {
        // Turn A was accepted as model-a/high. The user then selects model-b;
        // that later selection is not an input to A's line.
        assert_eq!(turn_head_line("model-a", "high"), "model-a · high");
        assert_ne!(turn_head_line("model-a", "high"), "model-b · high");
    }

    #[test]
    fn missing_receipt_fields_are_omitted_as_unknown() {
        assert_eq!(turn_head_line("", "high"), "модель не получена · high");
        assert_eq!(turn_head_line("model-a", ""), "model-a · усилие не получено");
        assert_eq!(turn_head_line("", ""), "модель и усилие не получены");
    }
}
