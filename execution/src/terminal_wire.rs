//! Negotiated, complete VT cell transport. No deltas or previous-frame state.
//!
//! `packed-v1` preserves every row-major cell as
//! `[text, foreground, background, flags, underline_color_or_null]`.
//! RGB is 0x00RRGGBB, named color is 0x01000000 | u16 index, indexed color is
//! 0x02000000 | u8 index. No text, cursor or selection is inferred or trimmed.

use crate::managed_terminal::{PtyCell, PtyColor, PtySnapshot};
use serde_json::Value;

pub const PACKED_V1: &str = "packed-v1";
pub const MAX_VISIBLE_CELLS: usize = 32768;
// Leave room for the receipt/identity wrapper. The reactor can omit the
// redundant ordinary application snapshot if the combined frame is larger.
const MAX_SNAPSHOT_BYTES: usize = crate::protocol::MAX_FRAME_BYTES - 16 * 1024;

type PackedCell = (String, u32, u32, u16, Option<u32>);

fn pack_color(color: &PtyColor) -> u32 {
    match *color {
        PtyColor::Named { index } => 0x01000000 | u32::from(index),
        PtyColor::Indexed { index } => 0x02000000 | u32::from(index),
        PtyColor::Rgb { r, g, b } => (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
    }
}

fn unpack_color(value: u32) -> Result<PtyColor, String> {
    match value >> 24 {
        0 => Ok(PtyColor::Rgb { r: (value >> 16) as u8, g: (value >> 8) as u8, b: value as u8 }),
        1 if value & 0x00ff0000 == 0 => Ok(PtyColor::Named { index: value as u16 }),
        2 if value & 0x00ffff00 == 0 => Ok(PtyColor::Indexed { index: value as u8 }),
        _ => Err("invalid packed terminal color tag/index".into()),
    }
}

/// Encode only the requested format. An older client receives legacy cells or
/// an explicit error, never an unnegotiated format or an empty cell array.
pub fn encode_snapshot(snapshot: &PtySnapshot, encoding: Option<&str>) -> Result<Value, String> {
    if encoding.is_some_and(|encoding| encoding != PACKED_V1) {
        return Err("unsupported terminal cell_encoding; supported: packed-v1".into());
    }
    let count = usize::from(snapshot.cols) * usize::from(snapshot.rows);
    if !(1..=512).contains(&snapshot.cols) || !(1..=256).contains(&snapshot.rows)
        || count > MAX_VISIBLE_CELLS || snapshot.cells.len() != count {
        return Err("terminal snapshot is not a complete bounded row-major grid".into());
    }
    let mut value = serde_json::to_value(snapshot).map_err(|error| error.to_string())?;
    if encoding == Some(PACKED_V1) {
        let cells: Vec<PackedCell> = snapshot.cells.iter().map(|cell| (
            cell.text.clone(), pack_color(&cell.fg), pack_color(&cell.bg), cell.flags,
            cell.underline_color.as_ref().map(pack_color),
        )).collect();
        value.as_object_mut().unwrap().remove("cells");
        value["cell_encoding"] = PACKED_V1.into();
        value["cells_complete"] = true.into();
        value["cell_data"] = serde_json::to_value(cells).map_err(|error| error.to_string())?;
    }
    let bytes = serde_json::to_vec(&value).map_err(|error| error.to_string())?.len();
    if bytes > MAX_SNAPSHOT_BYTES {
        return Err(if encoding.is_none() {
            "compact_required: request cell_encoding=packed-v1 for this complete viewport".into()
        } else {
            "complete packed terminal snapshot exceeds the IPC frame; choose a smaller viewport".into()
        });
    }
    Ok(value)
}

/// Window-side compatibility boundary: expand negotiated packed cells before
/// the existing RemoteSnapshot serde parser. Legacy snapshots pass unchanged.
pub fn expand_snapshot(mut value: Value) -> Result<Value, String> {
    let Some(encoding) = value.get("cell_encoding") else {
        if value.get("cell_data").is_some() { return Err("terminal cell_data is missing its encoding".into()); }
        return Ok(value);
    };
    if encoding.as_str() != Some(PACKED_V1) {
        return Err("unsupported terminal cell_encoding".into());
    }
    if value.get("cells_complete").and_then(Value::as_bool) != Some(true) || value.get("cells").is_some() {
        return Err("packed terminal snapshot is incomplete or ambiguous".into());
    }
    let cols = value.get("cols").and_then(Value::as_u64).filter(|cols| (1..=512).contains(cols))
        .ok_or("packed terminal cols must be an integer in 1..512")?;
    let rows = value.get("rows").and_then(Value::as_u64).filter(|rows| (1..=256).contains(rows))
        .ok_or("packed terminal rows must be an integer in 1..256")?;
    let count = (cols * rows) as usize;
    if count > MAX_VISIBLE_CELLS { return Err("packed terminal grid exceeds cell bound".into()); }
    let raw = value.get("cell_data").and_then(Value::as_array).ok_or("packed terminal cell_data must be an array")?;
    if raw.len() != count { return Err("packed terminal cell count does not match cols*rows".into()); }
    let packed: Vec<PackedCell> = serde_json::from_value(Value::Array(raw.clone()))
        .map_err(|error| format!("invalid packed terminal cell tuple: {error}"))?;
    let cells = packed.into_iter().map(|(text, fg, bg, flags, underline)| Ok(PtyCell {
        text, fg: unpack_color(fg)?, bg: unpack_color(bg)?, flags,
        underline_color: underline.map(unpack_color).transpose()?,
    })).collect::<Result<Vec<_>, String>>()?;
    value["cells"] = serde_json::to_value(cells).map_err(|error| error.to_string())?;
    let object = value.as_object_mut().unwrap();
    object.remove("cell_data");
    object.remove("cell_encoding");
    object.remove("cells_complete");
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed_terminal::{PtyCursor, PtySelection};

    fn sample() -> PtySnapshot {
        PtySnapshot {
            text: "\n你\n e\u{301}".into(), cursor_visible: true, finished: false, pid: Some(42), cols: 2, rows: 2,
            cells: vec![
                PtyCell { text: "你".into(), fg: PtyColor::Named { index: 256 }, bg: PtyColor::Named { index: 257 }, flags: 0x20, underline_color: None },
                PtyCell { text: "".into(), fg: PtyColor::Rgb { r: 0, g: 128, b: 255 }, bg: PtyColor::Indexed { index: 255 }, flags: 0x40, underline_color: Some(PtyColor::Named { index: 258 }) },
                PtyCell { text: " ".into(), fg: PtyColor::Named { index: 65535 }, bg: PtyColor::Rgb { r: 255, g: 0, b: 1 }, flags: u16::MAX, underline_color: Some(PtyColor::Indexed { index: 0 }) },
                PtyCell { text: "e\u{301}".into(), fg: PtyColor::Indexed { index: 10 }, bg: PtyColor::Rgb { r: 0, g: 0, b: 0 }, flags: 3, underline_color: Some(PtyColor::Rgb { r: 7, g: 8, b: 9 }) },
            ],
            cursor: PtyCursor { line: 1, column: 1, visible: true, shape: "beam".into() },
            selection: Some(PtySelection { start_line: 0, start_column: 0, end_line: 1, end_column: 1, is_block: true }),
        }
    }

    #[test]
    fn packed_roundtrip_preserves_all_cells_colors_cursor_selection_and_legacy() {
        let mut snapshot = sample();
        for encoding in [None, Some(PACKED_V1)] {
            let encoded = encode_snapshot(&snapshot, encoding).unwrap();
            let decoded: PtySnapshot = serde_json::from_value(expand_snapshot(encoded).unwrap()).unwrap();
            assert_eq!(decoded, snapshot);
            if encoding == Some(PACKED_V1) {
                println!("nonempty-selection-roundtrip={}", serde_json::json!({"source":snapshot,"restored":decoded}));
            }
        }
        // A repeated query with unchanged cells but changed cursor/selection
        // remains a complete frame and does not depend on a previous revision.
        snapshot.cursor.line = 0;
        snapshot.cursor.visible = false;
        snapshot.cursor_visible = false;
        snapshot.selection = None;
        let decoded: PtySnapshot = serde_json::from_value(expand_snapshot(encode_snapshot(&snapshot, Some(PACKED_V1)).unwrap()).unwrap()).unwrap();
        assert_eq!(decoded, snapshot);
        println!("cursor-and-selection-change-roundtrip={}", serde_json::json!({"source":snapshot,"restored":decoded}));
    }

    #[test]
    fn packed_decoder_rejects_partial_unknown_ambiguous_and_wrong_typed_cells() {
        let packed = encode_snapshot(&sample(), Some(PACKED_V1)).unwrap();
        for (pointer, invalid) in [
            ("/cell_encoding", serde_json::json!("future-v2")),
            ("/cells_complete", serde_json::json!(false)),
            ("/cols", serde_json::json!(1.5)),
            ("/cols", serde_json::json!(0)),
            ("/cols", serde_json::json!(513)),
            ("/rows", serde_json::json!(257)),
            ("/cell_data", serde_json::json!([])),
            ("/cell_data/0", serde_json::json!(["x",1,2,3])),
            ("/cell_data/0/0", serde_json::json!(123)),
            ("/cell_data/0/1", serde_json::json!(0x03000000u32)),
            ("/cell_data/0/1", serde_json::json!(0x01010000u32)),
            ("/cell_data/0/1", serde_json::json!(0x02000100u32)),
            ("/cell_data/0/3", serde_json::json!(65536)),
            ("/cell_data/0/4", serde_json::json!(-1)),
        ] {
            let mut invalid_frame = packed.clone();
            *invalid_frame.pointer_mut(pointer).unwrap() = invalid;
            assert!(expand_snapshot(invalid_frame).is_err(), "accepted invalid {pointer}");
        }
        let mut ambiguous = packed.clone(); ambiguous["cells"] = serde_json::json!([]);
        assert!(expand_snapshot(ambiguous).is_err());
        let mut untyped = packed.clone(); untyped.as_object_mut().unwrap().remove("cell_encoding");
        assert!(expand_snapshot(untyped).is_err());
        assert!(encode_snapshot(&sample(), Some("unsupported")).is_err());
    }
}
