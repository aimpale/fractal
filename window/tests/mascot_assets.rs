//! Mascot frame check, ported from window/tests/test_mascot_assets.py.
//!
//! Both generated indexes are read: the workbench dark sequence in r4/ui and
//! the light preview sequence that aliases the same frames. Every frame is
//! checked by file name, PNG format, RGBA mode, exact size, a transparent rail
//! edge and visible alpha. Frames are composited over the theme background and
//! the mean change, the seam between the last and the first frame and the 95th
//! percentile of the seam distribution are compared against the Python rules.
//!
//! Loading is kept apart from checking, so corrupted sequences are built in
//! memory from frames of this package. No temporary directories are created
//! and no files outside the package are read or removed.

use std::fs;
use std::path::{Path, PathBuf};

use image::{ColorType, ImageFormat};

const FRAMES: usize = 153;

struct Theme {
    name: &'static str,
    prefix: &'static str,
    side: u32,
    token: &'static str,
    tail: &'static str,
    index: PathBuf,
}

struct Sequence {
    background: [u8; 3],
    frames: Vec<image::RgbaImage>,
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn word_positions(text: &str, token: &str) -> Vec<usize> {
    let bytes = text.as_bytes();
    text.match_indices(token)
        .map(|(at, _)| at)
        .filter(|&at| at == 0 || !is_word(bytes[at - 1]))
        .collect()
}

fn series_block<'a>(index: &'a str, theme: &str) -> Option<&'a str> {
    let needle = format!("{theme}:");
    for at in word_positions(index, &needle) {
        let after = &index[at + needle.len()..];
        let trimmed = after.trim_start();
        if !trimmed.starts_with('[') {
            continue;
        }
        let body = at + needle.len() + (after.len() - trimmed.len()) + 1;
        if let Some(end) = index[body..].find("];") {
            return Some(&index[body..body + end]);
        }
    }
    None
}

fn image_urls(block: &str) -> Vec<&str> {
    let mut urls = Vec::new();
    let mut rest = block;
    while let Some(at) = rest.find("@image-url(\"") {
        let after = &rest[at + "@image-url(\"".len()..];
        let Some(end) = after.find("\")") else { break };
        urls.push(&after[..end]);
        rest = &after[end + 2..];
    }
    urls
}

fn color_token(text: &str, token: &str, tail: &str) -> Option<[u8; 3]> {
    for at in word_positions(text, token) {
        let rest = text[at + token.len()..].trim_start();
        let bytes = rest.as_bytes();
        if bytes.first() != Some(&b'#') || bytes.len() < 7 || !rest[7..].starts_with(tail) {
            continue;
        }
        let hex = &rest[1..7];
        let mut color = [0u8; 3];
        for (channel, chunk) in color.iter_mut().zip(hex.as_bytes().chunks(2)) {
            *channel = u8::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
        }
        return Some(color);
    }
    None
}

fn token_value(index: &str, token: &str, value: &str) -> bool {
    word_positions(index, token)
        .into_iter()
        .any(|at| index[at + token.len()..].trim_start().starts_with(value))
}

fn composited(rgba: &image::RgbaImage, background: [u8; 3]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity(rgba.pixels().len() * 3);
    for pixel in rgba.pixels() {
        let alpha = u32::from(pixel[3]);
        for (channel, base) in background.iter().enumerate() {
            let source = u32::from(pixel[channel]);
            // PIL's alpha_composite over an opaque canvas rounds, it does not truncate.
            let value = (source * alpha + u32::from(*base) * (255 - alpha) + 127) / 255;
            rgb.push(value as u8);
        }
    }
    rgb
}

fn mean_difference(left: &[u8], right: &[u8]) -> f64 {
    debug_assert_eq!(left.len(), right.len());
    let total: u64 = left
        .iter()
        .zip(right)
        .map(|(l, r)| u64::from(l.abs_diff(*r)))
        .sum();
    total as f64 / left.len() as f64
}

fn percentile_95(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let rank = (sorted.len() - 1) as f64 * 0.95;
    let low = rank.floor() as usize;
    let high = rank.ceil() as usize;
    sorted[low] + (sorted[high] - sorted[low]) * (rank - low as f64)
}

fn load_sequence(root: &Path, theme: &Theme) -> Sequence {
    let index = fs::read_to_string(&theme.index)
        .unwrap_or_else(|error| panic!("missing {} index {:?}: {error}", theme.name, theme.index));
    let block = series_block(&index, theme.name)
        .unwrap_or_else(|| panic!("missing {} sequence in Slint", theme.name));
    let urls = image_urls(block);
    assert_eq!(urls.len(), FRAMES, "{}", theme.name);

    let palette = fs::read_to_string(root.join("r4").join("ui").join("theme.slint"))
        .unwrap_or_else(|error| panic!("missing palette: {error}"));
    let background = color_token(&palette, theme.token, theme.tail)
        .unwrap_or_else(|| panic!("missing {} background", theme.name));

    let directory = theme.index.parent().expect("index has a parent");
    let mut frames = Vec::with_capacity(urls.len());
    for (i, url) in urls.iter().enumerate() {
        let path = directory.join(url);
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        assert_eq!(name, format!("{}-{i:03}.png", theme.prefix), "{}", theme.name);
        assert!(path.is_file(), "missing {} frame {i}: {url}", theme.name);
        let bytes = fs::read(&path).unwrap_or_else(|error| panic!("unreadable {name}: {error}"));
        assert_eq!(
            image::guess_format(&bytes).ok(),
            Some(ImageFormat::Png),
            "{name} is not PNG"
        );
        let frame = image::load_from_memory_with_format(&bytes, ImageFormat::Png)
            .unwrap_or_else(|error| panic!("undecodable {name}: {error}"));
        assert_eq!(frame.color(), ColorType::Rgba8, "{name} is not RGBA");
        frames.push(frame.to_rgba8());
    }

    Sequence { background, frames }
}

fn check_sequence(theme: &Theme, sequence: &Sequence) -> (f64, f64, f64) {
    assert_eq!(sequence.frames.len(), FRAMES, "{}", theme.name);

    let mut first: Option<Vec<u8>> = None;
    let mut previous: Option<Vec<u8>> = None;
    let mut differences: Vec<f64> = Vec::new();
    for (i, rgba) in sequence.frames.iter().enumerate() {
        let name = format!("{}-{i:03}.png", theme.prefix);
        assert_eq!(
            (rgba.width(), rgba.height()),
            (theme.side, theme.side),
            "{name} has the wrong size"
        );

        let mut visible = false;
        let mut rail = false;
        let last = theme.side as usize - 1;
        for (y, row) in rgba.rows().enumerate() {
            for (x, pixel) in row.enumerate() {
                let alpha = pixel[3];
                visible |= alpha != 0;
                rail |= (y == 0 || x == 0 || y == last || x == last) && alpha != 0;
            }
        }
        assert!(visible, "invisible {name}");
        assert!(!rail, "non-transparent rail edge in {name}");

        let rgb = composited(rgba, sequence.background);
        if let Some(previous) = previous.as_ref() {
            differences.push(mean_difference(&rgb, previous));
        }
        if first.is_none() {
            first = Some(rgb.clone());
        }
        previous = Some(rgb);
    }

    assert_eq!(
        differences.len(),
        sequence.frames.len() - 1,
        "incomplete {} cycle",
        theme.name
    );
    let seam = mean_difference(
        first.as_deref().expect("first frame"),
        previous.as_deref().expect("last frame"),
    );
    differences.push(seam);
    let mean = differences.iter().sum::<f64>() / differences.len() as f64;
    let p95 = percentile_95(&differences);
    assert!(mean > 0.05, "stationary {} sequence", theme.name);
    assert!(
        seam <= p95 * 1.5,
        "{} sequence jumps at wraparound",
        theme.name
    );
    (mean, seam, p95)
}

fn assert_sequence(root: &Path, theme: &Theme) -> (f64, f64, f64) {
    check_sequence(theme, &load_sequence(root, theme))
}

fn report(theme: &Theme, metrics: (f64, f64, f64)) {
    let (mean, seam, p95) = metrics;
    println!(
        "{}: frames={FRAMES} mean={mean:.6} seam={seam:.6} p95={p95:.6} seam<=p95*1.5={}",
        theme.name,
        seam <= p95 * 1.5
    );
}

fn dark_theme(root: &Path) -> Theme {
    Theme {
        name: "dark",
        prefix: "dark",
        side: 200,
        token: "dk-bg:",
        tail: ";",
        index: root.join("r4").join("ui").join("mascot-frames.slint"),
    }
}

#[test]
fn preview_light_sequence() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let theme = Theme {
        name: "light",
        prefix: "frame",
        side: 400,
        token: "bg:",
        tail: ".mix",
        index: root.join("preview").join("mascot-frames.slint"),
    };
    report(&theme, assert_sequence(&root, &theme));
}

#[test]
fn workbench_dark_sequence() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let theme = dark_theme(&root);
    let index = fs::read_to_string(&theme.index)
        .unwrap_or_else(|error| panic!("missing dark index {:?}: {error}", theme.index));
    assert!(token_value(&index, "fps:", "16;"), "dark index fps is not 16");
    assert!(
        token_value(&index, "light:", "[];"),
        "dark index carries a light series"
    );
    report(&theme, assert_sequence(&root, &theme));
}

fn rejection(theme: &Theme, sequence: &Sequence, needle: &str) {
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        check_sequence(theme, sequence);
    }))
    .err()
    .map(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
            .unwrap_or_default()
    })
    .unwrap_or_default();
    assert!(
        failure.contains(needle),
        "expected a {needle} rejection, got: {failure}"
    );
}

#[test]
fn corrupted_copy_is_rejected() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let theme = dark_theme(&root);
    let pristine = load_sequence(&root, &theme);
    let control = check_sequence(&theme, &pristine);
    assert!(control.0 > 0.05, "unmodified sequence must pass: {control:?}");

    let mut edge = load_sequence(&root, &theme);
    let frame = edge.frames.get_mut(1).expect("dark-001.png");
    for y in 0..frame.height() {
        frame.put_pixel(0, y, image::Rgba([255, 0, 0, 255]));
    }
    rejection(&theme, &edge, "non-transparent rail edge");

    let stationary = Sequence {
        background: pristine.background,
        frames: vec![pristine.frames[0].clone(); FRAMES],
    };
    rejection(&theme, &stationary, "stationary");

    let mut jump = load_sequence(&root, &theme);
    jump.frames[FRAMES - 1] = pristine.frames[90].clone();
    rejection(&theme, &jump, "jumps at wraparound");
}
