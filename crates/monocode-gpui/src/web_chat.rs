//! Dispatch native website accounts without sharing their profile or conversation bindings.
use gpui::App;
use std::path::Path;
use monocode_core::provider::Kind;
use serde_json::Value;

const MODEL_FILE: &str = "last-model.txt";
/// The model label last read from this account's website. It lets the composer
/// name the model while the hidden website host is still loading.
pub(crate) fn load_model(directory: &Path) -> Option<String> {
    let text = std::fs::read_to_string(directory.join(MODEL_FILE)).ok()?;
    let label = text.split_whitespace().collect::<Vec<_>>().join(" ");
    (!label.is_empty() && label.len() <= 200).then_some(label)
}
pub(crate) fn save_model(directory: &Path, label: &str) {
    if std::fs::create_dir_all(directory).is_ok() {
        let _ = std::fs::write(directory.join(MODEL_FILE), label);
    }
}
pub(crate) fn last_model(kind: Kind, id: &str, cx: &App) -> Option<String> {
    match kind {
        Kind::ClaudeWeb => crate::claude_web::last_model(id, cx),
        Kind::QwenWeb => crate::qwen_web::last_model(id, cx),
        _ => None,
    }
}

pub(crate) fn thread_for(kind: Kind, binding: &str, account: &str) -> Result<String, String> {
    match kind {
        Kind::ClaudeWeb => monocode_core::provider::claude_web::thread_for(binding, account),
        Kind::QwenWeb => monocode_core::provider::qwen_web::thread_for(binding, account),
        _ => Err("This provider does not use website conversations".into()),
    }
}
pub(crate) fn composer_control(
    kind: Kind,
    id: &str,
    action: &'static str,
    input: Value,
    cx: &mut App,
) -> Result<async_channel::Receiver<Result<Value, String>>, String> {
    match kind {
        Kind::ClaudeWeb => crate::claude_web::composer_control(id, action, input, cx),
        Kind::QwenWeb => crate::qwen_web::composer_control(id, action, input, cx),
        _ => Err("This provider does not use website controls".into()),
    }
}
pub(crate) fn open_account(kind: Kind, id: &str, cx: &mut App) -> Result<(), String> {
    match kind {
        Kind::ClaudeWeb => crate::claude_web::open_account(id, cx),
        Kind::QwenWeb => crate::qwen_web::open_account(id, cx),
        _ => Err("This provider does not use browser sign-in".into()),
    }
}
pub(crate) fn forget_account(
    kind: Kind,
    id: &str,
    cx: &mut App,
    reply: impl FnOnce(Result<(), String>) + 'static,
) {
    match kind {
        Kind::ClaudeWeb => crate::claude_web::forget_account(id, cx, reply),
        Kind::QwenWeb => crate::qwen_web::forget_account(id, cx, reply),
        _ => reply(Err("This provider does not use browser sign-in".into())),
    }
}
pub(crate) fn navigate(kind: Kind, id: &str, url: &str, cx: &mut App) -> Result<(), String> {
    match kind {
        Kind::ClaudeWeb => crate::claude_web::navigate(id, url, cx),
        Kind::QwenWeb => crate::qwen_web::navigate(id, url, cx),
        _ => Err("This provider does not use website conversations".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_seen_model_round_trips_per_account_directory_and_ignores_junk() {
        let dir = std::env::temp_dir().join(format!(
            "monocode-web-model-{}",
            monocode_core::mono::new_id()
        ));
        assert_eq!(load_model(&dir), None);
        save_model(&dir, "  Sonnet   5.5 ");
        assert_eq!(load_model(&dir).as_deref(), Some("Sonnet 5.5"));
        save_model(&dir, &"x".repeat(500));
        assert_eq!(load_model(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn website_binding_cannot_cross_provider_origins() {
        let account = "default";
        let uuid = "5fe39414-5df1-4f2d-badb-171c24378cc0";
        let claude = monocode_core::provider::claude_web::binding(
            account,
            &format!("https://claude.ai/chat/{uuid}"),
        )
        .unwrap();
        let qwen = monocode_core::provider::qwen_web::binding(
            account,
            &format!("https://chat.qwen.ai/c/{uuid}"),
        )
        .unwrap();
        assert!(thread_for(Kind::ClaudeWeb, &claude, account).is_ok());
        assert!(thread_for(Kind::QwenWeb, &qwen, account).is_ok());
        assert!(thread_for(Kind::QwenWeb, &claude, account).is_err());
        assert!(thread_for(Kind::ClaudeWeb, &qwen, account).is_err());
        assert!(thread_for(Kind::Codex, &qwen, account).is_err());
    }
}
