#![cfg(windows)]

#[path = "../src/managed_terminal.rs"]
mod managed_terminal;

use managed_terminal::{ManagedTerminal, PtySpec};
use std::time::{Duration, Instant};

fn spec(program: &str, args: &[&str]) -> PtySpec {
    PtySpec {
        program: program.into(),
        args: args.iter().map(|arg| (*arg).to_string()).collect(),
        cwd: ".".into(),
        env: Vec::new(),
        cols: 80,
        rows: 24,
    }
}

fn wait_for_text(terminal: &mut ManagedTerminal, needle: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let snapshot = terminal.snapshot();
        if snapshot.text.contains(needle) {
            return snapshot.text;
        }
        if Instant::now() >= deadline {
            panic!("PTY text did not contain {needle:?}: {}", snapshot.text);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn conpty_renders_output_and_reports_owned_pid() {
    let mut terminal = ManagedTerminal::start(spec("cmd.exe", &["/c", "echo MANAGED_TERMINAL_OK"])).unwrap();
    wait_for_text(&mut terminal, "MANAGED_TERMINAL_OK");
    let snapshot = terminal.snapshot();
    if let Some(pid) = snapshot.pid {
        assert!(pid > 0, "owned PTY PID must be a real process id");
    }
    let started = Instant::now();
    terminal.stop();
    assert!(started.elapsed() < Duration::from_secs(3), "stop must be bounded");
    assert!(terminal.is_finished());
    assert!(terminal.snapshot().finished);
}

#[test]
fn write_sends_exact_raw_bytes_to_the_shell() {
    let mut terminal = ManagedTerminal::start(spec("cmd.exe", &[])).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    // The CRLF is supplied by the caller; the primitive adds nothing.
    terminal.write(b"echo MANAGED_RAW_OK\r\n").unwrap();
    wait_for_text(&mut terminal, "MANAGED_RAW_OK");
    terminal.stop();
}

#[test]
fn cursor_and_owned_child_exit_are_observed() {
    let mut terminal = ManagedTerminal::start(spec("cmd.exe", &["/c", "echo CURSOR_READY"])).unwrap();
    wait_for_text(&mut terminal, "CURSOR_READY");
    assert!(terminal.snapshot().cursor_visible, "standard SHOW_CURSOR signal");
    let deadline = Instant::now() + Duration::from_secs(15);
    while !terminal.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(terminal.is_finished(), "owned child exit must be observed");
    assert!(terminal.snapshot().finished);
    terminal.stop();
}

#[test]
fn snapshot_preserves_styles_cursor_and_survives_resize() {
    let mut terminal = ManagedTerminal::start(spec(
        "powershell.exe",
        &["-NoProfile", "-NoLogo"],
    ))
    .unwrap();
    std::thread::sleep(Duration::from_millis(250));
    // The command is caller-supplied raw input; the primitive adds no bytes.
    terminal
        .write(b"Write-Host 'STYLE_MENU' -ForegroundColor Red\r\n")
        .unwrap();
    wait_for_text(&mut terminal, "STYLE_MENU");
    let before = terminal.snapshot();
    assert_eq!(before.cols, 80);
    assert_eq!(before.rows, 24);
    assert_eq!(before.cells.len(), 80 * 24);
    assert!(before.cursor.visible, "cursor must stay visible");
    let default_fg = before
        .cells
        .iter()
        .find(|cell| cell.text == " ")
        .map(|cell| cell.fg.clone());
    assert!(
        before.cells.iter().any(|cell| {
            cell.text == "S" && Some(&cell.fg) != default_fg.as_ref()
        }),
        "visible native-menu color/style must survive export: {:?}",
        before.cells.iter().filter(|cell| cell.text == "S").collect::<Vec<_>>()
    );

    terminal.resize(100, 30).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let after = terminal.snapshot();
        if after.cols == 100 && after.rows == 30 {
            assert!(after.text.contains("STYLE_MENU"), "resize must not lose text");
            assert_eq!(after.cells.len(), 100 * 30);
            assert!(
                after.cells.iter().any(|cell| {
                    cell.text == "S" && Some(&cell.fg) != default_fg.as_ref()
                }),
                "resize must not lose the visible style"
            );
            assert!(after.cursor.line < 30 && after.cursor.column < 100);
            break;
        }
        if Instant::now() >= deadline {
            panic!("VT did not resize: {}x{}", after.cols, after.rows);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    terminal.stop();
}

#[test]
fn stop_of_a_running_shell_is_bounded() {
    let mut terminal = ManagedTerminal::start(spec("cmd.exe", &[])).unwrap();
    std::thread::sleep(Duration::from_millis(150));
    let started = Instant::now();
    terminal.stop();
    assert!(started.elapsed() < Duration::from_secs(3), "running-shell stop must be bounded");
    assert!(terminal.is_finished());
}
