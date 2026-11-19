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
use alacritty_terminal::term::{Config, Term, TermMode};
#[cfg(windows)]
use alacritty_terminal::tty::{self, Options, Shell};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::{Arc, mpsc};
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PtySnapshot {
    pub text: String,
    pub cursor_visible: bool,
    pub finished: bool,
    pub pid: Option<u32>,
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
        let forward_input = input.clone();
        let events = rx;
        let forwarder = std::thread::spawn(move || {
            while let Ok(event) = events.recv() {
                match event {
                    Event::PtyWrite(text) => {
                        let _ = forward_input.send(Msg::Input(text.into_bytes().into()));
                    }
                    Event::TextAreaSizeRequest(reply) => {
                        let _ = forward_input.send(Msg::Input(
                            reply(WindowSize {
                                num_lines: spec.rows,
                                num_cols: spec.cols,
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
        })
    }

    /// Exact raw bytes; no added Enter/translation.
    pub fn write(&self, bytes: &[u8]) -> Result<(), String> {
        self.input
            .send(Msg::Input(bytes.to_vec().into()))
            .map_err(|error| error.to_string())
    }

    pub fn snapshot(&mut self) -> PtySnapshot {
        let finished = self.is_finished();
        let grid = self.term.lock();
        let mut text = String::new();
        for cell in grid.grid().display_iter() {
            if cell.point.column.0 == 0 {
                text.push('\n');
            }
            text.push(cell.c);
        }
        let cursor_visible = grid.mode().contains(TermMode::SHOW_CURSOR);
        PtySnapshot {
            text,
            cursor_visible,
            finished,
            pid: self.pid,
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

    pub fn snapshot(&mut self) -> PtySnapshot {
        PtySnapshot {
            text: String::new(),
            cursor_visible: false,
            finished: true,
            pid: None,
        }
    }

    pub fn is_finished(&mut self) -> bool {
        true
    }

    pub fn stop(&mut self) {}
}
