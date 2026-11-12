//! Worktree-scoped web-link routing through the shell.
use gpui::{App, Window};
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = web_links, no_json)]
pub(crate) struct Open {
    pub url: String,
    pub cwd: Option<String>,
    pub invert: bool,
    pub embedded: Option<bool>,
}
pub(crate) fn request(url: &str, invert: bool, window: &mut Window, cx: &mut App) {
    window.dispatch_action(
        Box::new(Open {
            url: url.into(),
            cwd: None,
            invert,
            embedded: None,
        }),
        cx,
    );
}
