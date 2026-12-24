//! Delegation presets (FR-015): named worker/reviewer defaults a lead can
//! invoke by name instead of repeating provider+model+mode. Explicit
//! request fields always win over preset defaults, and the merged result
//! still passes the same pinned-model validation as a direct request.
use crate::delegation::{DelegateRequest, Mode, ReviewRequest};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub mode: Option<Mode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

/// Built-in presets. Providers/modes only — models stay caller-pinned
/// unless a preset carries one explicitly, so builtins never silently
/// select (or upgrade to) a priced model.
pub fn builtins() -> Vec<Preset> {
    vec![
        Preset {
            name: "review-kiro".into(),
            provider: "kiro".into(),
            mode: Some(Mode::ReadOnly),
            ..Default::default()
        },
        Preset {
            name: "worker-cursor".into(),
            provider: "cursor".into(),
            mode: Some(Mode::ReadOnly),
            ..Default::default()
        },
        Preset {
            name: "worker-codex".into(),
            provider: "codex".into(),
            mode: Some(Mode::ReadOnly),
            ..Default::default()
        },
        Preset {
            name: "explore-opencode".into(),
            provider: "opencode".into(),
            mode: Some(Mode::ReadOnly),
            ..Default::default()
        },
    ]
}

/// Load user presets from `<project>/.monocode/delegation-presets.json`
/// (a JSON array). Missing/unreadable files yield just the builtins;
/// user presets shadow builtins by name.
pub fn load(project_root: &Path) -> Vec<Preset> {
    let mut all = builtins();
    let path = project_root
        .join(".monocode")
        .join("delegation-presets.json");
    let bounded = std::fs::metadata(&path).is_ok_and(|m| m.len() <= 256 * 1024);
    if bounded {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(user) = serde_json::from_str::<Vec<Preset>>(&text) {
                for preset in user {
                    if preset.name.trim().is_empty() || preset.provider.trim().is_empty() {
                        continue;
                    }
                    all.retain(|p| p.name != preset.name);
                    all.push(preset);
                }
            }
        }
    }
    all
}

pub fn find<'a>(presets: &'a [Preset], name: &str) -> Option<&'a Preset> {
    presets.iter().find(|p| p.name == name)
}

/// Merge preset defaults into a request. Explicit request fields win:
/// non-empty provider, present model/account/effort, non-default mode
/// (non-read_only), and non-empty files are never overwritten.
pub fn apply(req: &mut DelegateRequest, preset: &Preset) {
    if req.provider.trim().is_empty() {
        req.provider = preset.provider.clone();
    }
    if req.model.is_none() {
        req.model = preset.model.clone();
    }
    if req.account.is_none() {
        req.account = preset.account.clone();
    }
    if req.effort.is_none() {
        req.effort = preset.effort.clone();
    }
    if req.mode == Mode::ReadOnly {
        if let Some(mode) = preset.mode {
            req.mode = mode;
        }
    }
    if req.files.is_empty() && !preset.files.is_empty() {
        req.files = preset.files.clone();
    }
}

/// Resolve `req.preset` (when set) against `presets`, mutating the request
/// in place. Errors name the available presets.
/// ReviewRequest counterpart of `apply` (mode is always read-only there).
pub fn apply_review(req: &mut ReviewRequest, preset: &Preset) {
    if req.provider.trim().is_empty() {
        req.provider = preset.provider.clone();
    }
    if req.model.is_none() {
        req.model = preset.model.clone();
    }
    if req.account.is_none() {
        req.account = preset.account.clone();
    }
    if req.effort.is_none() {
        req.effort = preset.effort.clone();
    }
}

pub fn resolve_review(req: &mut ReviewRequest, presets: &[Preset]) -> Result<(), String> {
    let Some(name) = req.preset.take() else {
        return Ok(());
    };
    let name = name.trim().to_string();
    if name.is_empty() {
        return Ok(());
    }
    let preset = find(presets, &name).ok_or_else(|| {
        format!(
            "Unknown delegation preset '{name}'. Available: {}",
            presets
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    apply_review(req, preset);
    Ok(())
}

pub fn resolve(req: &mut DelegateRequest, presets: &[Preset]) -> Result<(), String> {
    let Some(name) = req.preset.take() else {
        return Ok(());
    };
    let name = name.trim().to_string();
    if name.is_empty() {
        return Ok(());
    }
    let preset = find(presets, &name).ok_or_else(|| {
        format!(
            "Unknown delegation preset '{name}'. Available: {}",
            presets
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    apply(req, preset);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn request() -> DelegateRequest {
        DelegateRequest {
            task: "do it".into(),
            ..Default::default()
        }
    }

    #[test]
    fn preset_fills_only_empty_fields_and_explicit_wins() {
        let preset = Preset {
            name: "p".into(),
            provider: "cursor".into(),
            model: Some("muse-ember-1.1".into()),
            mode: Some(Mode::Shared),
            files: vec!["src".into()],
            ..Default::default()
        };
        let mut req = request();
        apply(&mut req, &preset);
        assert_eq!(req.provider, "cursor");
        assert_eq!(req.model.as_deref(), Some("muse-ember-1.1"));
        assert_eq!(req.mode, Mode::Shared);
        assert_eq!(req.files, vec!["src".to_string()]);

        let mut explicit = DelegateRequest {
            provider: "kiro".into(),
            model: Some("opus-5.6".into()),
            task: "x".into(),
            ..Default::default()
        };
        apply(&mut explicit, &preset);
        assert_eq!(explicit.provider, "kiro", "explicit provider wins");
        assert_eq!(explicit.model.as_deref(), Some("opus-5.6"));
    }

    #[test]
    fn resolve_unknown_preset_lists_available() {
        let mut req = request();
        req.preset = Some("nope".into());
        let err = resolve(&mut req, &builtins()).unwrap_err();
        assert!(err.contains("Unknown delegation preset 'nope'"), "{err}");
        assert!(err.contains("review-kiro"), "{err}");
    }

    #[test]
    fn user_presets_shadow_builtins_and_invalid_entries_skip() {
        let dir = tempfile::tempdir().unwrap();
        let presets_dir = dir.path().join(".monocode");
        fs::create_dir_all(&presets_dir).unwrap();
        fs::write(
            presets_dir.join("delegation-presets.json"),
            r#"[{"name":"review-kiro","provider":"codex","model":"gpt-6-luna"},
                {"name":"","provider":"cursor"},
                {"name":"broken"}]"#,
        )
        .unwrap();
        let presets = load(dir.path());
        let shadowed = find(&presets, "review-kiro").unwrap();
        assert_eq!(shadowed.provider, "codex");
        assert_eq!(shadowed.model.as_deref(), Some("gpt-6-luna"));
        assert!(find(&presets, "worker-cursor").is_some());
        assert_eq!(presets.iter().filter(|p| p.name.is_empty()).count(), 0);
        assert!(find(&presets, "broken").is_none());
    }

    #[test]
    fn resolved_request_still_passes_pinned_model_validation() {
        let presets = builtins();
        let mut req = request();
        req.preset = Some("worker-cursor".into());
        resolve(&mut req, &presets).unwrap();
        // Builtin carries no model: validation must still demand a pin.
        assert!(crate::delegation::validate_delegate(&req).is_err());
        req.model = Some("muse-ember-1.1".into());
        let v = crate::delegation::validate_delegate(&req).unwrap();
        assert_eq!(v.model, "muse-ember-1.1");
        assert_eq!(v.kind, crate::provider::Kind::Cursor);
    }
}
