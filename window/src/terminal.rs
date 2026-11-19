//! Native Codex TUI in a ConPTY, backed by alacritty_terminal's VT model.
//!
//! The window owns the PTY child; the app-server remains host-owned and is
//! reached through the endpoint reported by the host. The native TUI executes
//! `/` and `/clear`; this module never parses or reimplements those commands.

use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty::{self, Options, Shell};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone)]
struct Listener(mpsc::Sender<Event>);
impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

struct Size {
    cols: usize,
    rows: usize,
}
impl Dimensions for Size {
    fn columns(&self) -> usize { self.cols }
    fn screen_lines(&self) -> usize { self.rows }
    fn total_lines(&self) -> usize { self.rows }
}

pub struct TerminalSession {
    term: Arc<FairMutex<Term<Listener>>>,
    input: EventLoopSender,
    events: mpsc::Receiver<Event>,
    worker: Option<JoinHandle<()>>,
    forwarder: Option<JoinHandle<()>>,
    finished: bool,
}

impl TerminalSession {
    pub fn start_shell(program: &str, args: Vec<String>, cwd: &str, env: Vec<(String, String)>, cols: u16, rows: u16) -> Result<Self, String> {
        let size = WindowSize { num_lines: rows, num_cols: cols, cell_width: 8, cell_height: 16 };
        let options = Options {
            shell: Some(Shell::new(program.to_string(), args)),
            working_directory: Some(PathBuf::from(cwd)),
            drain_on_exit: true,
            env: env.into_iter().collect(),
            escape_args: true,
        };
        let (tx, rx) = mpsc::channel();
        let listener = Listener(tx);
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &Size { cols: cols as usize, rows: rows as usize }, listener.clone())));
        let pty = tty::new(&options, size, 0).map_err(|error| format!("conpty: {error}"))?;
        let worker = EventLoop::new(term.clone(), listener, pty, true, false)
            .map_err(|error| format!("terminal event loop: {error}"))?;
        let input = worker.channel();
        let join = worker.spawn();
        let watcher = std::thread::spawn(move || { let _ = join.join(); });
        Ok(Self { term, input, events: rx, worker: Some(watcher), forwarder: None, finished: false })
    }

    /// `codex resume --remote` for a materialized thread, or a fresh native
    /// thread (`--remote` only) for an empty history.
    pub fn start_codex(endpoint: &str, thread: Option<&str>, cwd: &str, profile: Option<&str>, cols: u16, rows: u16) -> Result<Self, String> {
        let exe = std::env::var("FRACTAL_CODEX_EXE").unwrap_or_else(|_| {
            r"C:\Users\admin\AppData\Roaming\npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe".into()
        });
        let mut args = Vec::new();
        if let Some(thread) = thread.filter(|thread| !thread.is_empty()) {
            args.extend(["resume".into(), "--remote".into(), endpoint.into(), "--cd".into(), cwd.into(), "--no-alt-screen".into(), thread.into()]);
        } else {
            args.extend(["--remote".into(), endpoint.into(), "--cd".into(), cwd.into(), "--no-alt-screen".into()]);
        }
        let mut env = vec![("TERM".into(), "xterm-256color".into())];
        if let Some(profile) = profile.filter(|profile| !profile.is_empty()) {
            env.push(("CODEX_HOME".into(), profile.into()));
        }
        let mut session = Self::start_shell(&exe, args, cwd, env, cols, rows)?;
        // Forward the VT events that must be written back to the PTY. The
        // native TUI remains the only command interpreter.
        let input = session.input.clone();
        let events = std::mem::replace(&mut session.events, mpsc::channel().1);
        let forwarder = std::thread::spawn(move || {
            while let Ok(event) = events.recv() {
                match event {
                    Event::PtyWrite(text) => { let _ = input.send(Msg::Input(text.into_bytes().into())); }
                    Event::TextAreaSizeRequest(reply) => { let _ = input.send(Msg::Input(reply(WindowSize { num_lines: 28, num_cols: 120, cell_width: 8, cell_height: 16 }).into_bytes().into())); }
                    Event::ChildExit(_) => break,
                    _ => {}
                }
            }
        });
        session.forwarder = Some(forwarder);
        Ok(session)
    }

    pub fn snapshot(&self) -> String {
        let grid = self.term.lock();
        let mut output = String::new();
        for cell in grid.grid().display_iter() {
            if cell.point.column.0 == 0 { output.push('\n'); }
            output.push(cell.c);
        }
        output
    }

    /// Standard VT input readiness already maintained by the terminal model.
    /// This is only an additional signal; it does not prove Folder Trust or a
    /// semantic native-menu readiness.
    pub fn cursor_visible(&self) -> bool {
        self.term.lock().mode().contains(TermMode::SHOW_CURSOR)
    }

    pub fn send_text(&self, text: &str) -> Result<(), String> {
        self.input.send(Msg::Input(text.as_bytes().to_vec().into())).map_err(|error| error.to_string())
    }

    pub fn send_enter(&self) -> Result<(), String> {
        self.send_text("\r")
    }

    pub fn is_finished(&mut self) -> bool {
        if self.finished { return true; }
        let finished = self.worker.as_ref().is_some_and(|worker| worker.is_finished());
        self.finished = finished;
        finished
    }

    pub fn stop(&mut self) {
        let _ = self.input.send(Msg::Shutdown);
        if let Some(worker) = self.worker.take() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while !worker.is_finished() && Instant::now() < deadline { std::thread::sleep(Duration::from_millis(10)); }
            let _ = worker.join();
        }
        if let Some(forwarder) = self.forwarder.take() { let _ = forwarder.join(); }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conpty_renders_a_simple_command() {
        let session = TerminalSession::start_shell(
            "cmd.exe",
            vec!["/c".into(), "echo ALACRITTY_TUI_OK".into()],
            ".",
            vec![],
            80,
            24,
        ).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if session.snapshot().contains("ALACRITTY_TUI_OK") { return; }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("PTY screen did not contain the command output: {}", session.snapshot());
    }

    #[test]
    fn conpty_exposes_the_standard_show_cursor_signal() {
        let session = TerminalSession::start_shell(
            "cmd.exe",
            vec!["/c".into(), "echo CURSOR_READY".into()],
            ".",
            vec![],
            80,
            24,
        ).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if session.snapshot().contains("CURSOR_READY") {
                assert!(session.cursor_visible(), "SHOW_CURSOR is the standard VT cursor mode");
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("PTY screen did not contain the command output");
    }

    #[test]
    fn conpty_reports_finished_after_the_owned_child_exits() {
        let mut session = TerminalSession::start_shell(
            "cmd.exe",
            vec!["/c".into(), "exit".into()],
            ".",
            vec![],
            80,
            24,
        ).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if session.is_finished() { return; }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("PTY did not report the owned child exit");
    }
}

/// grokbot: emergency standalone CLI (r4 "Открыть в терминале (аварийно)").
/// The same native session continues in a separate console window, without
/// Fractal processing. Not the standard E1 in-window path.
pub fn spawn_codex_console(endpoint: &str, thread: Option<&str>, cwd: &str, profile: Option<&str>) -> Result<std::process::Child, String> {
    let exe = std::env::var("FRACTAL_CODEX_EXE").unwrap_or_else(|_| {
        r"C:\Users\admin\AppData\Roaming\npm\node_modules\@openai\codex\node_modules\@openai\codex-win32-x64\vendor\x86_64-pc-windows-msvc\bin\codex.exe".into()
    });
    let mut cmd = std::process::Command::new(&exe);
    match thread.filter(|thread| !thread.is_empty()) {
        Some(thread) => { cmd.args(["resume", "--remote", endpoint, "--cd", cwd, thread]); }
        None => { cmd.args(["--remote", endpoint, "--cd", cwd]); }
    }
    if !cwd.is_empty() { cmd.current_dir(cwd); }
    if let Some(profile) = profile.filter(|profile| !profile.is_empty()) { cmd.env("CODEX_HOME", profile); }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        cmd.creation_flags(CREATE_NEW_CONSOLE);
    }
    cmd.spawn().map_err(|error| format!("{exe}: {error}"))
}
