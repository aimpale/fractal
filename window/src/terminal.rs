//! Remote hosted-terminal facade.
//!
//! The managed PTY/VT lives in the existing host. The window is only a renderer
//! and input client over the existing private IPC; it must not create a local
//! ConPTY or open a third unconfirmed pipe. The standalone emergency CLI stays a
//! separate local process owned by the user.
//!
//! Terminal grids are negotiated explicitly. We ask the host for
//! `cell_encoding=packed-v1`; the shared execution decoder expands that payload
//! back into the existing row-major cell shape before serde sees it. Legacy
//! snapshots (text and/or a plain `cells` array) still pass through unchanged.

use serde::Deserialize;

#[cfg(windows)]
pub use fractal_execution::managed_terminal::{PtyCell, PtyColor, PtyCursor, PtySelection};

#[cfg(not(windows))]
mod portable {
    use serde::Deserialize;

    #[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    pub enum PtyColor {
        Named { index: u16 },
        Indexed { index: u8 },
        Rgb { r: u8, g: u8, b: u8 },
    }

    #[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
    #[serde(default)]
    pub struct PtyCell {
        pub text: String,
        pub fg: PtyColor,
        pub bg: PtyColor,
        pub flags: u16,
        pub underline_color: Option<PtyColor>,
    }

    impl Default for PtyColor {
        fn default() -> Self { Self::Named { index: 0 } }
    }

    impl Default for PtyCell {
        fn default() -> Self {
            Self { text: String::new(), fg: PtyColor::default(), bg: PtyColor::default(), flags: 0, underline_color: None }
        }
    }

    #[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
    #[serde(default)]
    pub struct PtyCursor {
        pub line: u32,
        pub column: u32,
        pub visible: bool,
        pub shape: String,
    }

    #[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
    #[serde(default)]
    pub struct PtySelection {
        pub start_line: u32,
        pub start_column: u32,
        pub end_line: u32,
        pub end_column: u32,
        pub is_block: bool,
    }
}

#[cfg(not(windows))]
pub use portable::{PtyCell, PtyColor, PtyCursor, PtySelection};

/// Maximum visible grid accepted from the host. The producer and packed decoder
/// use the same bound, so a larger grid is foreign data and never becomes a
/// partial/empty screen.
pub const MAX_VISIBLE_CELLS: usize = 32768;
pub const MAX_COLS: usize = 512;
pub const MAX_ROWS: usize = 256;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct RemoteSnapshot {
    pub terminal_id: String,
    pub text: String,
    pub cursor_visible: bool,
    pub finished: bool,
    pub pid: Option<u32>,
    pub revision: u64,
    pub cols: u16,
    pub rows: u16,
    pub cells: Vec<PtyCell>,
    pub cursor: Option<PtyCursor>,
    pub selection: Option<PtySelection>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct RemoteOpen {
    pub terminal_id: String,
    pub renderer_token: String,
    pub snapshot: Option<RemoteSnapshot>,
}

/// A complete, bounded row-major grid taken from an actual host snapshot.
#[derive(Clone, Copy, Debug)]
pub struct CompleteGrid<'a> {
    pub cells: &'a [PtyCell],
    pub cols: usize,
    pub rows: usize,
}

impl<'a> CompleteGrid<'a> {
    pub fn cell(&self, line: usize, column: usize) -> Option<&'a PtyCell> {
        (line < self.rows && column < self.cols)
            .then(|| self.cells.get(line * self.cols + column))
            .flatten()
    }
}

impl RemoteSnapshot {
    /// Only an explicit, complete and bounded row-major grid is rendered as a
    /// grid. Anything else remains legacy text; it is not padded or guessed.
    pub fn complete_grid(&self) -> Option<CompleteGrid<'_>> {
        let cols = usize::from(self.cols);
        let rows = usize::from(self.rows);
        if !(1..=MAX_COLS).contains(&cols) || !(1..=MAX_ROWS).contains(&rows) {
            return None;
        }
        let count = cols.checked_mul(rows)?;
        if count > MAX_VISIBLE_CELLS || self.cells.len() != count {
            return None;
        }
        Some(CompleteGrid { cells: &self.cells, cols, rows })
    }

    /// Real text of a native selection, or `None` when the snapshot has no
    /// selection or no complete grid. No cell is synthesized.
    pub fn selection_text(&self) -> Option<String> {
        let selection = self.selection.as_ref()?;
        let grid = self.complete_grid()?;
        let mut out = String::new();
        let mut wrote_row = false;
        for line in 0..grid.rows {
            let mut row = String::new();
            let mut row_selected = false;
            for column in 0..grid.cols {
                if !selection_contains(selection, line, column) {
                    continue;
                }
                row_selected = true;
                if let Some(cell) = grid.cell(line, column) {
                    row.push_str(&cell.text);
                }
            }
            if row_selected {
                if wrote_row { out.push('\n'); }
                out.push_str(&row);
                wrote_row = true;
            }
        }
        (!out.is_empty() || wrote_row).then_some(out)
    }
}

/// Inclusive selection test, matching the native selection range (the host
/// already applies the anchor/side reduction). Block selections are rectangular;
/// ordinary selections are row-major from start to end.
pub fn selection_contains(selection: &PtySelection, line: usize, column: usize) -> bool {
    let line = line as u64;
    let column = column as u64;
    let start_line = u64::from(selection.start_line);
    let start_column = u64::from(selection.start_column);
    let end_line = u64::from(selection.end_line);
    let end_column = u64::from(selection.end_column);
    if selection.is_block {
        let (top, bottom) = if start_line <= end_line { (start_line, end_line) } else { (end_line, start_line) };
        let (left, right) = if start_column <= end_column { (start_column, end_column) } else { (end_column, start_column) };
        (top..=bottom).contains(&line) && (left..=right).contains(&column)
    } else {
        let (start, end) = if (start_line, start_column) <= (end_line, end_column) {
            ((start_line, start_column), (end_line, end_column))
        } else {
            ((end_line, end_column), (start_line, start_column))
        };
        start <= (line, column) && (line, column) <= end
    }
}

#[cfg(windows)]
pub fn expand_snapshot(value: serde_json::Value) -> Result<serde_json::Value, String> {
    fractal_execution::terminal_wire::expand_snapshot(value)
}

#[cfg(not(windows))]
pub fn expand_snapshot(value: serde_json::Value) -> Result<serde_json::Value, String> {
    if value.get("cell_encoding").is_some() {
        return Err("packed terminal cells require the Windows host".into());
    }
    if value.get("cell_data").is_some() {
        return Err("terminal cell_data is missing its encoding".into());
    }
    Ok(value)
}

pub fn parse_snapshot(value: &serde_json::Value) -> Result<RemoteSnapshot, String> {
    let expanded = expand_snapshot(value.clone()).map_err(|error| format!("terminal.snapshot: {error}"))?;
    let snapshot: RemoteSnapshot = serde_json::from_value(expanded).map_err(|error| format!("terminal.snapshot: {error}"))?;
    // A padded/partial grid is not a complete grid. Keep the legacy text, but
    // never turn partial cells into a screen with invented blanks.
    if !snapshot.cells.is_empty() && snapshot.complete_grid().is_none() {
        return Err("terminal.snapshot carries a partial or oversized cell grid".into());
    }
    Ok(snapshot)
}

pub fn parse_open(value: &serde_json::Value) -> Result<RemoteOpen, String> {
    let mut value = value.clone();
    if let Some(snapshot) = value.get("snapshot").cloned() {
        let expanded = expand_snapshot(snapshot).map_err(|error| format!("terminal.open/attach: {error}"))?;
        value["snapshot"] = expanded;
    }
    serde_json::from_value(value).map_err(|error| format!("terminal.open/attach: {error}"))
}

/// Emergency only: a separate native console process. It is not the managed
/// hosted terminal and is never stopped by a hosted lease/close.
pub fn spawn_codex_console(
    endpoint: &str,
    thread: Option<&str>,
    cwd: &str,
    profile: Option<&str>,
) -> Result<std::process::Child, String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy() -> serde_json::Value {
        serde_json::json!({
            "terminal_id": "terminal-a",
            "text": "native output\nsecond line",
            "cursor_visible": true,
            "finished": false,
            "pid": 42,
            "revision": 7
        })
    }

    #[test]
    fn parses_exact_legacy_snapshot_and_open_shapes_without_inventing_a_grid() {
        let snapshot = parse_snapshot(&legacy()).expect("snapshot");
        assert_eq!(snapshot.terminal_id, "terminal-a");
        assert!(snapshot.cursor_visible);
        assert_eq!(snapshot.pid, Some(42));
        assert_eq!(snapshot.revision, 7);
        assert_eq!(snapshot.text, "native output\nsecond line");
        assert!(snapshot.complete_grid().is_none());
        assert!(snapshot.cursor.is_none());
        assert!(snapshot.selection.is_none());

        let unknown_pid = parse_snapshot(&serde_json::json!({
            "terminal_id": "terminal-a", "text": "", "cursor_visible": false,
            "finished": false, "pid": null, "revision": 1
        })).expect("unknown pid");
        assert_eq!(unknown_pid.pid, None);

        let open = parse_open(&serde_json::json!({
            "terminal_id": "terminal-a",
            "renderer_token": "renderer-a",
            "snapshot": {"text": "ready", "cursor_visible": true, "finished": false, "revision": 2}
        })).expect("open");
        assert_eq!(open.terminal_id, "terminal-a");
        assert_eq!(open.renderer_token, "renderer-a");
        assert_eq!(open.snapshot.expect("snapshot").revision, 2);
    }

    #[test]
    fn absent_optional_fields_are_honest_defaults() {
        let open = parse_open(&serde_json::json!({"terminal_id": "terminal-a"}))
            .expect("minimal open");
        assert!(open.renderer_token.is_empty());
        assert!(open.snapshot.is_none());
    }

    #[test]
    fn a_foreign_partial_grid_is_rejected_instead_of_becoming_an_empty_screen() {
        let mut value = legacy();
        value["cols"] = 3.into();
        value["rows"] = 2.into();
        value["cells"] = serde_json::json!([{
            "text":"x",
            "fg":{"kind":"named","index":256},
            "bg":{"kind":"named","index":257},
            "flags":0,
            "underline_color":null
        }]);
        assert!(parse_snapshot(&value).is_err());
        value["cols"] = 513.into();
        value["rows"] = 1.into();
        assert!(parse_snapshot(&value).is_err());
    }

    #[test]
    fn selection_text_uses_real_cells_and_real_range() {
        let cell = |text: &str| serde_json::json!({
            "text": text,
            "fg": {"kind":"named","index":256},
            "bg": {"kind":"named","index":257},
            "flags": 0,
            "underline_color": null
        });
        let snapshot = parse_snapshot(&serde_json::json!({
            "terminal_id":"t", "text":"ab\ncd", "revision":1, "cols":2, "rows":2,
            "cells":[cell("a"),cell("b"),cell("c"),cell("d")],
            "selection":{"start_line":0,"start_column":0,"end_line":1,"end_column":1,"is_block":false}
        })).expect("snapshot");
        assert_eq!(snapshot.selection_text().as_deref(), Some("ab\ncd"));
        assert!(selection_contains(snapshot.selection.as_ref().unwrap(), 0, 1));
        let block = PtySelection { start_line: 0, start_column: 1, end_line: 1, end_column: 1, is_block: true };
        assert!(selection_contains(&block, 0, 1) && selection_contains(&block, 1, 1));
        assert!(!selection_contains(&block, 0, 0) && !selection_contains(&block, 1, 0));
    }

    #[cfg(windows)]
    #[test]
    fn packed_v1_is_expanded_before_the_existing_parser_and_legacy_still_parses() {
        use fractal_execution::managed_terminal::{PtyCell, PtyColor, PtyCursor, PtySelection, PtySnapshot};

        let snapshot = PtySnapshot {
            text: "你 e\u{301}".into(), cursor_visible: true, finished: false, pid: Some(42),
            cols: 2, rows: 2,
            cells: vec![
                PtyCell { text: "你".into(), fg: PtyColor::Named { index: 256 }, bg: PtyColor::Named { index: 257 }, flags: 0x20, underline_color: None },
                PtyCell { text: "".into(), fg: PtyColor::Rgb { r: 0, g: 128, b: 255 }, bg: PtyColor::Indexed { index: 255 }, flags: 0x40, underline_color: Some(PtyColor::Named { index: 258 }) },
                PtyCell { text: " ".into(), fg: PtyColor::Named { index: 65535 }, bg: PtyColor::Rgb { r: 255, g: 0, b: 1 }, flags: u16::MAX, underline_color: Some(PtyColor::Indexed { index: 0 }) },
                PtyCell { text: "e\u{301}".into(), fg: PtyColor::Indexed { index: 10 }, bg: PtyColor::Rgb { r: 0, g: 0, b: 0 }, flags: 3, underline_color: Some(PtyColor::Rgb { r: 7, g: 8, b: 9 }) },
            ],
            cursor: PtyCursor { line: 1, column: 1, visible: true, shape: "beam".into() },
            selection: Some(PtySelection { start_line: 0, start_column: 0, end_line: 1, end_column: 1, is_block: true }),
        };

        for encoding in [None, Some(fractal_execution::terminal_wire::PACKED_V1)] {
            let mut encoded = fractal_execution::terminal_wire::encode_snapshot(&snapshot, encoding).unwrap();
            encoded["terminal_id"] = "terminal-packed".into();
            encoded["revision"] = 9.into();
            let parsed = parse_snapshot(&encoded).expect("packed/legacy snapshot");
            assert_eq!(parsed.terminal_id, "terminal-packed");
            assert_eq!(parsed.cols, 2);
            assert_eq!(parsed.rows, 2);
            assert_eq!(parsed.cells, snapshot.cells);
            assert_eq!(parsed.text, snapshot.text);
            assert_eq!(parsed.cursor.as_ref(), Some(&snapshot.cursor));
            assert_eq!(parsed.selection.as_ref(), snapshot.selection.as_ref());
            assert!(parsed.complete_grid().is_some());
        }

        // terminal.open/attach nests the same negotiated snapshot; the decoder
        // must run before the outer serde parser as well.
        let packed = fractal_execution::terminal_wire::encode_snapshot(&snapshot, Some(fractal_execution::terminal_wire::PACKED_V1)).unwrap();
        let open = parse_open(&serde_json::json!({
            "terminal_id": "terminal-packed",
            "renderer_token": "renderer-packed",
            "snapshot": packed
        })).expect("packed open");
        assert_eq!(open.terminal_id, "terminal-packed");
        let nested = open.snapshot.expect("nested snapshot");
        assert_eq!(nested.cells, snapshot.cells);
        assert!(nested.complete_grid().is_some());
    }

    #[cfg(windows)]
    #[test]
    fn packed_unknown_partial_and_ambiguous_payloads_are_rejected() {
        use fractal_execution::managed_terminal::{PtyCell, PtyColor, PtyCursor, PtySnapshot};

        let snapshot = PtySnapshot {
            text: "ab".into(), cursor_visible: true, finished: false, pid: None, cols: 2, rows: 1,
            cells: vec![
                PtyCell { text: "a".into(), fg: PtyColor::Named { index: 7 }, bg: PtyColor::Named { index: 0 }, flags: 0, underline_color: None },
                PtyCell { text: "b".into(), fg: PtyColor::Rgb { r: 1, g: 2, b: 3 }, bg: PtyColor::Indexed { index: 4 }, flags: 2, underline_color: None },
            ],
            cursor: PtyCursor { line: 0, column: 1, visible: true, shape: "block".into() },
            selection: None,
        };
        let packed = fractal_execution::terminal_wire::encode_snapshot(&snapshot, Some(fractal_execution::terminal_wire::PACKED_V1)).unwrap();
        let mut invalid = packed.clone();
        invalid["cell_encoding"] = "future-v2".into();
        assert!(parse_snapshot(&invalid).is_err());
        let mut missing = packed.clone();
        missing["cell_data"][0] = serde_json::json!(["a", 1, 2]);
        assert!(parse_snapshot(&missing).is_err());
        let mut ambiguous = packed.clone();
        ambiguous["cells"] = serde_json::json!([]);
        assert!(parse_snapshot(&ambiguous).is_err());
        let mut partial = packed;
        partial["cell_data"] = serde_json::json!([]);
        assert!(parse_snapshot(&partial).is_err());
    }
}
