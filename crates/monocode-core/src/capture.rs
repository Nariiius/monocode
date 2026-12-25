//! Floating Capture (Ghostex parity): settings, trigger requests, and
//! capture records for prompting agents from any app with a marked-up
//! screenshot. The GPUI side owns windows/screencapture; this module is
//! the durable, testable core: settings file, request inbox file,
//! capture log, and stroke flattening onto PNGs.

use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub enabled: bool,
    /// Floating button position (top-left, logical px), persisted across launches.
    pub button_x: Option<f32>,
    pub button_y: Option<f32>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            button_x: None,
            button_y: None,
        }
    }
}

pub fn settings_path(root: &Path) -> PathBuf {
    root.join("floating-capture.json")
}

pub fn load_settings(root: &Path) -> Settings {
    match std::fs::read(settings_path(root)) {
        Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
        Err(_) => Settings::default(),
    }
}

pub fn save_settings(root: &Path, settings: &Settings) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let path = settings_path(root);
    let bytes = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(tmp, path).map_err(|e| e.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    Area,
    App,
    Screen,
    Prompt,
}
impl CaptureMode {
    pub fn id(self) -> &'static str {
        match self {
            CaptureMode::Area => "area",
            CaptureMode::App => "app",
            CaptureMode::Screen => "screen",
            CaptureMode::Prompt => "prompt",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "area" | "a" => Some(CaptureMode::Area),
            "app" | "window" | "space" => Some(CaptureMode::App),
            "screen" | "f" => Some(CaptureMode::Screen),
            "prompt" | "panel" | "t" => Some(CaptureMode::Prompt),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CaptureRequest {
    mode: String,
    at_ms: i64,
}

pub fn request_path(root: &Path) -> PathBuf {
    root.join("capture-request.json")
}

/// Queue a capture action for the running app (CLI / external trigger).
pub fn write_request(root: &Path, mode: CaptureMode) -> Result<(), String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let request = CaptureRequest {
        mode: mode.id().to_string(),
        at_ms: crate::time::now_ms() as i64,
    };
    let bytes = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
    std::fs::write(request_path(root), bytes).map_err(|e| e.to_string())
}

/// Consume a pending capture request (reads and deletes the file).
pub fn take_request(root: &Path) -> Option<CaptureMode> {
    let path = request_path(root);
    let bytes = std::fs::read(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    let request: CaptureRequest = serde_json::from_slice(&bytes).ok()?;
    CaptureMode::parse(&request.mode)
}

/// One sent capture, logged durably.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub image_path: String,
    pub prompt: String,
    pub to_session: Option<i64>,
    pub created_at: i64,
}

pub fn log_path(root: &Path) -> PathBuf {
    root.join("captures.jsonl")
}

pub fn append_record(root: &Path, record: &Record) -> Result<(), String> {
    let path = log_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let line = serde_json::to_string(record).map_err(|e| e.to_string())?;
    writeln!(file, "{line}").map_err(|e| e.to_string())
}

pub fn recent_records(root: &Path, limit: usize) -> Vec<Record> {
    let Ok(text) = std::fs::read_to_string(log_path(root)) else {
        return Vec::new();
    };
    let mut out: Vec<Record> = Vec::new();
    for line in text.lines().rev().filter(|line| !line.trim().is_empty()) {
        if let Ok(record) = serde_json::from_str::<Record>(line) {
            out.push(record);
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

/// Where captures are saved for the user (Ghostex: ~/Documents/Screenshots).
pub fn screenshots_dir(home: &Path) -> PathBuf {
    home.join("Documents").join("Screenshots")
}

/// A markup stroke in relative (0..1) image coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Stroke {
    Rect { x: f32, y: f32, w: f32, h: f32 },
    Arrow { x1: f32, y1: f32, x2: f32, y2: f32 },
}

const STROKE_RGB: [u8; 3] = [220, 38, 38];

fn stamp(image: &mut image::RgbaImage, cx: i32, cy: i32, radius: i32) {
    let (w, h) = (image.width() as i32, image.height() as i32);
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if dx * dx + dy * dy > radius * radius {
                continue;
            }
            let (x, y) = (cx + dx, cy + dy);
            if x >= 0 && y >= 0 && x < w && y < h {
                image.put_pixel(
                    x as u32,
                    y as u32,
                    image::Rgba([STROKE_RGB[0], STROKE_RGB[1], STROKE_RGB[2], 255]),
                );
            }
        }
    }
}

fn draw_line(image: &mut image::RgbaImage, x0: f32, y0: f32, x1: f32, y1: f32, radius: i32) {
    let (w, h) = (image.width() as f32, image.height() as f32);
    let steps = ((x1 - x0).abs() * w).max((y1 - y0).abs() * h).max(1.0) as i32;
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let x = (x0 + (x1 - x0) * t) * w;
        let y = (y0 + (y1 - y0) * t) * h;
        stamp(image, x.round() as i32, y.round() as i32, radius);
    }
}

/// Burn rects/arrows into the PNG at `src`, writing `dst`.
pub fn flatten(src: &Path, strokes: &[Stroke], dst: &Path) -> Result<(), String> {
    let mut image = image::open(src)
        .map_err(|e| format!("Could not open capture {src:?}: {e}"))?
        .to_rgba8();
    let radius = ((image.width() / 320).max(1)) as i32;
    for stroke in strokes {
        match *stroke {
            Stroke::Rect { x, y, w, h } => {
                draw_line(&mut image, x, y, x + w, y, radius);
                draw_line(&mut image, x + w, y, x + w, y + h, radius);
                draw_line(&mut image, x + w, y + h, x, y + h, radius);
                draw_line(&mut image, x, y + h, x, y, radius);
            }
            Stroke::Arrow { x1, y1, x2, y2 } => {
                draw_line(&mut image, x1, y1, x2, y2, radius);
                // Arrowhead: two short lines back from the tip.
                let (w_px, h_px) = (image.width() as f32, image.height() as f32);
                let angle = (y2 - y1).atan2((x2 - x1) * (w_px / h_px.max(1.0)));
                let head = 14.0 / w_px.max(1.0);
                for spread in [-0.45f32, 0.45] {
                    let a = angle + std::f32::consts::PI + spread;
                    // Convert back to relative coords (x scaled by aspect).
                    let hx = x2 + (head * a.cos()) * (h_px / w_px.max(1.0));
                    let hy = y2 + head * a.sin();
                    draw_line(&mut image, x2, y2, hx, hy, radius);
                }
            }
        }
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    image
        .save(dst)
        .map_err(|e| format!("Could not save marked capture {dst:?}: {e}"))
}

/// CLI: `capture area|app|screen|prompt [--root DIR]` writes a request
/// for the running app; `capture on|off|status` manages the toggle.
pub fn cli(args: &[String], root: &Path) -> Result<(), String> {
    let action = args.first().map(String::as_str);
    match action {
        Some("on") => {
            let mut settings = load_settings(root);
            settings.enabled = true;
            save_settings(root, &settings)?;
            println!("floating capture on");
        }
        Some("off") => {
            let mut settings = load_settings(root);
            settings.enabled = false;
            save_settings(root, &settings)?;
            println!("floating capture off");
        }
        Some("status") | None => {
            let settings = load_settings(root);
            println!("enabled={}", settings.enabled);
        }
        Some(other) => {
            let mode = CaptureMode::parse(other)
                .ok_or_else(|| format!("unknown capture action '{other}'"))?;
            if !load_settings(root).enabled {
                return Err(
                    "Floating Capture is off; enable it in MonoCode (Computer Use panel) or `capture on`"
                        .into(),
                );
            }
            write_request(root, mode)?;
            println!("capture {} requested", mode.id());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_request_and_records_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!load_settings(dir.path()).enabled);
        let mut settings = Settings::default();
        settings.enabled = true;
        settings.button_x = Some(12.0);
        save_settings(dir.path(), &settings).unwrap();
        assert_eq!(load_settings(dir.path()), settings);
        write_request(dir.path(), CaptureMode::Area).unwrap();
        assert_eq!(take_request(dir.path()), Some(CaptureMode::Area));
        assert_eq!(take_request(dir.path()), None, "request consumed once");
        append_record(
            dir.path(),
            &Record {
                id: "c1".into(),
                image_path: "/tmp/x.png".into(),
                prompt: "hi".into(),
                to_session: Some(7),
                created_at: 1,
            },
        )
        .unwrap();
        let recent = recent_records(dir.path(), 5);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].prompt, "hi");
    }

    #[test]
    fn flatten_burns_rect_and_arrow() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.png");
        let image = image::RgbaImage::from_pixel(40, 30, image::Rgba([255, 255, 255, 255]));
        image.save(&src).unwrap();
        let dst = dir.path().join("out.png");
        flatten(
            &src,
            &[
                Stroke::Rect {
                    x: 0.25,
                    y: 0.25,
                    w: 0.5,
                    h: 0.5,
                },
                Stroke::Arrow {
                    x1: 0.1,
                    y1: 0.9,
                    x2: 0.9,
                    y2: 0.1,
                },
            ],
            &dst,
        )
        .unwrap();
        let marked = image::open(&dst).unwrap().to_rgba8();
        // Rect corner (10, 7) area should be stroked red (25% of 40x30).
        let corner = marked.get_pixel(10, 7).0;
        assert_eq!(
            [corner[0], corner[1], corner[2]],
            STROKE_RGB,
            "rect border burned"
        );
        // Arrow tip near (36, 3).
        let tip = marked.get_pixel(35, 3).0;
        assert_eq!([tip[0], tip[1], tip[2]], STROKE_RGB, "arrow tip burned");
        // Untouched interior stays white.
        let inside = marked.get_pixel(32, 20).0;
        assert_eq!([inside[0], inside[1], inside[2]], [255, 255, 255]);
    }

    #[test]
    fn mode_parsing() {
        assert_eq!(CaptureMode::parse("area"), Some(CaptureMode::Area));
        assert_eq!(CaptureMode::parse("A"), Some(CaptureMode::Area));
        assert_eq!(CaptureMode::parse("window"), Some(CaptureMode::App));
        assert_eq!(CaptureMode::parse("F"), Some(CaptureMode::Screen));
        assert_eq!(CaptureMode::parse("t"), Some(CaptureMode::Prompt));
        assert_eq!(CaptureMode::parse("bogus"), None);
    }
}
