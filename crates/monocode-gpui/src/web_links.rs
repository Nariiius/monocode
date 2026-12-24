//! Route web links from Monocode surfaces through the workspace browser.
use gpui::{App, ClickEvent, Modifiers, Window};

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = web_links, no_json)]
pub(crate) struct Open {
    pub url: String,
    pub external: bool,
}

pub(crate) fn system_modifier(modifiers: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.platform
    } else {
        modifiers.control
    }
}

pub(crate) fn click(url: &str, event: &ClickEvent, window: &mut Window, cx: &mut App) {
    request(url, system_modifier(event.modifiers()), window, cx);
}

pub(crate) fn request(url: &str, external: bool, window: &mut Window, cx: &mut App) {
    window.dispatch_action(
        Box::new(Open {
            url: url.into(),
            external,
        }),
        cx,
    );
}

pub(crate) fn request_active(url: &str, external: bool, cx: &mut App) {
    let action = Open {
        url: url.into(),
        external,
    };
    cx.defer(move |cx| cx.dispatch_action(&action));
}
