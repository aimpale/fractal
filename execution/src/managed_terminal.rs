//! Managed ConPTY/VT terminal primitive for the existing Fractal host.
//!
//! This is the ready `TerminalSession` mechanics moved out of the window crate:
//! `alacritty_terminal` owns the ConPTY child and VT model, the host owns the
//! instance and lifecycle, and no GUI/Slint type is referenced here.
//!
//! The module intentionally knows nothing about Codex, profiles, auth, native
//! sessions, memory, renderer tokens or leases. The caller passes the exact
//! program/args/cwd/env/screen and owns those policies.

#[cfg(windows)]
use alacritty_terminal::event::{Event, EventListener, WindowSize};
#[cfg(windows)]
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
#[cfg(windows)]
use alacritty_terminal::grid::Dimensions;
#[cfg(windows)]
use alacritty_terminal::sync::FairMutex;
#[cfg(windows)]
use alacritty_terminal::term::{Config, Term};
#[cfg(windows)]
use alacritty_terminal::tty::{self, Options, Shell};
#[cfg(windows)]
use alacritty_terminal::vte::ansi::{Color, CursorShape};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::{Arc, Mutex as StdMutex, mpsc};
#[cfg(windows)]
use std::thread::JoinHandle;
#[cfg(windows)]
use std::time::{Duration, Instant};

/// Exact process and screen request. The primitive does not choose or inspect
/// any provider/profile/native-session policy.
#[derive(Clone, Debug)]
pub struct PtySpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PtyColor {
    Named { index: u16 },
    Indexed { index: u8 },
    Rgb { r: u8, g: u8, b: u8 },
}

/// One visible grid cell. `text` includes combining/zero-width characters;
/// `flags` is the exact alacritty `Flags` bitmask (inverse, bold, underline,
/// wide character, ...), which preserves native menu/current-item emphasis.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PtyCell {
    pub text: String,
    pub fg: PtyColor,
    pub bg: PtyColor,
    pub flags: u16,
    pub underline_color: Option<PtyColor>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PtyCursor {
    pub line: u32,
    pub column: u32,
    pub visible: bool,
    pub shape: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PtySelection {
    pub start_line: u32,
    pub start_column: u32,
    pub end_line: u32,
    pub end_column: u32,
    pub is_block: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PtySnapshot {
    pub text: String,
    pub cursor_visible: bool,
    pub finished: bool,
    pub pid: Option<u32>,
    pub cols: u16,
    pub rows: u16,
    /// Row-major visible grid; the same top-left order as `text`.
    pub cells: Vec<PtyCell>,
    pub cursor: PtyCursor,
    pub selection: Option<PtySelection>,
}

#[cfg(windows)]
#[derive(Clone)]
struct Listener(mpsc::Sender<Event>);

#[cfg(windows)]
impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.0.send(event);
    }
}

#[cfg(windows)]
struct Size {
    cols: usize,
    rows: usize,
}

#[cfg(windows)]
impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.cols
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn total_lines(&self) -> usize {
        self.rows
    }
}

#[cfg(windows)]
pub struct ManagedTerminal {
    term: Arc<FairMutex<Term<Listener>>>,
    input: EventLoopSender,
    worker: Option<JoinHandle<()>>,
    forwarder: Option<JoinHandle<()>>,
    finished: bool,
    stopped: bool,
    pid: Option<u32>,
    /// Current viewport for VT `TextAreaSizeRequest` replies; updated by
    /// `resize` before the event loop applies the same size.
    size: Arc<StdMutex<(u16, u16)>>,
}

#[cfg(windows)]
impl ManagedTerminal {
    pub fn start(spec: PtySpec) -> Result<Self, String> {
        if spec.cols == 0 || spec.rows == 0 {
            return Err("terminal size must be non-zero".into());
        }
        let size = WindowSize {
            num_lines: spec.rows,
            num_cols: spec.cols,
            cell_width: 8,
            cell_height: 16,
        };
        let options = Options {
            shell: Some(Shell::new(spec.program, spec.args)),
            working_directory: Some(PathBuf::from(spec.cwd)),
            drain_on_exit: true,
            env: spec.env.into_iter().collect(),
            escape_args: true,
        };
        let (tx, rx) = mpsc::channel();
        let listener = Listener(tx);
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &Size {
                cols: spec.cols as usize,
                rows: spec.rows as usize,
            },
            listener.clone(),
        )));
        let pty = tty::new(&options, size, 0).map_err(|error| format!("conpty: {error}"))?;
        // PID is available through the owned ConPTY child watcher before the
        // PTY is moved into the event loop. None remains honest/acceptable.
        let pid = pty.child_watcher().pid().map(|pid| pid.get());
        let worker = EventLoop::new(term.clone(), listener.clone(), pty, true, false)
            .map_err(|error| format!("terminal event loop: {error}"))?;
        let input = worker.channel();
        let join = worker.spawn();
        let watcher = std::thread::spawn(move || {
            let _ = join.join();
        });

        // VT replies (DSR/DA/window-size reports) must return to the PTY. The
        // native program remains the only interpreter of its own input.
        let size = Arc::new(StdMutex::new((spec.cols, spec.rows)));
        let forward_size = size.clone();
        let forward_input = input.clone();
        let events = rx;
        let forwarder = std::thread::spawn(move || {
            while let Ok(event) = events.recv() {
                match event {
                    Event::PtyWrite(text) => {
                        let _ = forward_input.send(Msg::Input(text.into_bytes().into()));
                    }
                    Event::TextAreaSizeRequest(reply) => {
                        let (cols, rows) = *forward_size
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        let _ = forward_input.send(Msg::Input(
                            reply(WindowSize {
                                num_lines: rows,
                                num_cols: cols,
                                cell_width: 8,
                                cell_height: 16,
                            })
                            .into_bytes()
                            .into(),
                        ));
                    }
                    Event::ChildExit(_) => break,
                    _ => {}
                }
            }
        });

        Ok(Self {
            term,
            input,
            worker: Some(watcher),
            forwarder: Some(forwarder),
            finished: false,
            stopped: false,
            pid,
            size,
        })
    }

    /// Exact raw bytes; no added Enter/translation.
    pub fn write(&self, bytes: &[u8]) -> Result<(), String> {
        self.input
            .send(Msg::Input(bytes.to_vec().into()))
            .map_err(|error| error.to_string())
    }

    /// Resize the existing ConPTY/VT. This is not a new terminal or a second
    /// screen model; it forwards the standard alacritty resize message.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<(), String> {
        if cols == 0 || rows == 0 {
            return Err("terminal size must be non-zero".into());
        }
        // `Msg::Resize` resizes the ConPTY only; alacritty's event loop does
        // not resize the VT grid itself. Keep the existing model in step so
        // screen export and cursor coordinates use the same dimensions.
        self.term.lock().resize(Size {
            cols: cols as usize,
            rows: rows as usize,
        });
        self.input
            .send(Msg::Resize(WindowSize {
                num_lines: rows,
                num_cols: cols,
                cell_width: 8,
                cell_height: 16,
            }))
            .map_err(|error| error.to_string())?;
        *self
            .size
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = (cols, rows);
        Ok(())
    }

    pub fn snapshot(&mut self) -> PtySnapshot {
        let finished = self.is_finished();
        let grid = self.term.lock();
        let content = grid.renderable_content();
        let (fallback_cols, fallback_rows) = *self
            .size
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let cols = grid.columns() as u16;
        let rows = grid.screen_lines() as u16;
        let cols = if cols == 0 { fallback_cols } else { cols };
        let rows = if rows == 0 { fallback_rows } else { rows };
        let mut text = String::new();
        let mut cells = Vec::with_capacity(cols as usize * rows as usize);
        for cell in content.display_iter {
            if cell.point.column.0 == 0 {
                text.push('\n');
            }
            text.push(cell.c);
            let mut cell_text = String::new();
            cell_text.push(cell.c);
            if let Some(zerowidth) = cell.zerowidth() {
                cell_text.extend(zerowidth);
            }
            cells.push(PtyCell {
                text: cell_text,
                fg: pty_color(cell.fg),
                bg: pty_color(cell.bg),
                flags: cell.flags.bits(),
                underline_color: cell.underline_color().map(pty_color),
            });
        }
        let cursor = content.cursor;
        let cursor_visible = cursor.shape != CursorShape::Hidden;
        let selection = content.selection.map(|selection| PtySelection {
            start_line: selection.start.line.0.max(0) as u32,
            start_column: selection.start.column.0 as u32,
            end_line: selection.end.line.0.max(0) as u32,
            end_column: selection.end.column.0 as u32,
            is_block: selection.is_block,
        });
        PtySnapshot {
            text,
            cursor_visible,
            finished,
            pid: self.pid,
            cols,
            rows,
            cells,
            cursor: PtyCursor {
                line: cursor.point.line.0.max(0) as u32,
                column: cursor.point.column.0 as u32,
                visible: cursor_visible,
                shape: format!("{:?}", cursor.shape).to_lowercase(),
            },
            selection,
        }
    }

    pub fn is_finished(&mut self) -> bool {
        if self.finished {
            return true;
        }
        let finished = self
            .worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished());
        self.finished = finished;
        finished
    }

    /// Bounded stop of this instance's own PTY/event loop. It never scans or
    /// kills by PID; `Msg::Shutdown` is the PTY-owned close path. If a broken
    /// worker does not finish within the deadline, its handle is detached
    /// instead of blocking Drop forever.
    pub fn stop(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        self.finished = true;
        let _ = self.input.send(Msg::Shutdown);
        if let Some(worker) = self.worker.take() {
            bounded_join(worker, Duration::from_secs(2));
        }
        if let Some(forwarder) = self.forwarder.take() {
            bounded_join(forwarder, Duration::from_millis(500));
        }
    }
}

#[cfg(windows)]
impl Drop for ManagedTerminal {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(windows)]
fn pty_color(color: Color) -> PtyColor {
    match color {
        Color::Named(named) => PtyColor::Named {
            index: named as u16,
        },
        Color::Indexed(index) => PtyColor::Indexed { index },
        Color::Spec(rgb) => PtyColor::Rgb {
            r: rgb.r,
            g: rgb.g,
            b: rgb.b,
        },
    }
}

#[cfg(windows)]
fn bounded_join(handle: JoinHandle<()>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while !handle.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    if handle.is_finished() {
        let _ = handle.join();
    } else {
        // Detach only; no PID-only kill and no unbounded Drop.
        drop(handle);
    }
}

#[cfg(not(windows))]
pub struct ManagedTerminal;

#[cfg(not(windows))]
impl ManagedTerminal {
    pub fn start(_spec: PtySpec) -> Result<Self, String> {
        Err("managed terminal is only supported on Windows ConPTY".into())
    }

    pub fn write(&self, _bytes: &[u8]) -> Result<(), String> {
        Err("managed terminal is only supported on Windows ConPTY".into())
    }

    pub fn resize(&mut self, _cols: u16, _rows: u16) -> Result<(), String> {
        Err("managed terminal is only supported on Windows ConPTY".into())
    }

    pub fn snapshot(&mut self) -> PtySnapshot {
        PtySnapshot {
            text: String::new(),
            cursor_visible: false,
            finished: true,
            pid: None,
            cols: 0,
            rows: 0,
            cells: Vec::new(),
            cursor: PtyCursor {
                line: 0,
                column: 0,
                visible: false,
                shape: "hidden".into(),
            },
            selection: None,
        }
    }

    pub fn is_finished(&mut self) -> bool {
        true
    }

    pub fn stop(&mut self) {}
}
