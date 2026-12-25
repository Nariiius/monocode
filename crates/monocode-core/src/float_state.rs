//! Floating-window placement state (borrowed pattern from Ghostex
//! Capture): where a floating panel was last left, per screen, and
//! whether it docked to a screen edge as a thin tab. Persisted as
//! `project-float.json` in the app data root. Coordinates are GPUI
//! screen-local pixels (same space `Window::bounds` returns).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Drop this close to a screen edge and the panel docks as a thin tab.
pub const DOCK_SNAP: f32 = 28.0;
/// Width of the docked tab.
pub const TAB_WIDTH: f32 = 24.0;
/// Height of the docked tab.
pub const TAB_HEIGHT: f32 = 144.0;
/// How long the pointer must leave a docked-open panel before it
/// collapses back to the tab (Ghostex uses 350ms).
pub const DOCK_CLOSE_DELAY_MS: u64 = 350;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DockEdge {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedPlacement {
    pub x: f32,
    pub y: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dock: Option<DockEdge>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindowFrame {
    pub display: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FloatState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(default)]
    pub placements: BTreeMap<String, SavedPlacement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<SavedWindowFrame>,
}

pub fn state_path(root: &Path) -> PathBuf {
    root.join("project-float.json")
}

pub fn load(root: &Path) -> FloatState {
    std::fs::read_to_string(state_path(root))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn save(root: &Path, state: &FloatState) -> Result<(), String> {
    let path = state_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())
}

/// The edge a drop at `origin_x` (with `width`) should dock to, if any:
/// within `DOCK_SNAP` of the display's left or right side.
pub fn dock_edge_for(display_width: f32, origin_x: f32, width: f32) -> Option<DockEdge> {
    if origin_x < DOCK_SNAP {
        Some(DockEdge::Left)
    } else if display_width - (origin_x + width) < DOCK_SNAP {
        Some(DockEdge::Right)
    } else {
        None
    }
}

/// Clamp an origin so a frame of `size` stays inside the visible area
/// (origins are absolute GPUI coords; visible is (x, y, w, h)).
pub fn clamp_origin(
    origin: (f32, f32),
    size: (f32, f32),
    visible: (f32, f32, f32, f32),
) -> (f32, f32) {
    let (vx, vy, vw, vh) = visible;
    (
        origin.0.clamp(vx, (vx + vw - size.0).max(vx)),
        origin.1.clamp(vy, (vy + vh - size.1).max(vy)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dock_snap_edges() {
        assert_eq!(dock_edge_for(1000., 10., 680.), Some(DockEdge::Left));
        assert_eq!(dock_edge_for(1000., 300., 680.), Some(DockEdge::Right));
        assert_eq!(dock_edge_for(1000., 100., 680.), None);
    }

    #[test]
    fn clamp_keeps_inside_visible() {
        assert_eq!(
            clamp_origin((-50., 900.), (680., 600.), (0., 0., 1000., 800.)),
            (0., 200.)
        );
        assert_eq!(
            clamp_origin((100., 100.), (680., 600.), (0., 0., 1000., 800.)),
            (100., 100.)
        );
    }

    #[test]
    fn save_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("monocode-float-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut state = FloatState::default();
        state.display = Some("disp-1".into());
        state.placements.insert(
            "disp-1".into(),
            SavedPlacement {
                x: 10.,
                y: 20.,
                dock: Some(DockEdge::Right),
            },
        );
        state.frame = Some(SavedWindowFrame {
            display: "disp-1".into(),
            x: 1.,
            y: 2.,
            width: 680.,
            height: 600.,
        });
        save(&dir, &state).unwrap();
        assert_eq!(load(&dir), state);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
