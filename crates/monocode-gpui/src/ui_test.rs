//! Opt-in snapshots of native components using an offscreen Metal renderer.
//! No user profile, accounts, provider processes or desktop pixels are accessed.
use gpui::{AnyWindowHandle, HeadlessAppContext};
use std::{path::PathBuf, sync::Arc};

pub(crate) fn context() -> HeadlessAppContext {
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_apple::AppleTextSystem::new()),
        Arc::new(crate::assets::Assets),
        || {
            Ok(Some(Box::new(
                gpui_apple::metal_renderer::MetalHeadlessRenderer::new(),
            )))
        },
    );
    cx.update(|cx| {
        let preferences = crate::settings::Preferences::default();
        crate::theme::configure(&preferences, false);
        cx.set_global(preferences);
        cx.set_reduce_motion(true);
    });
    cx
}

pub(crate) fn capture(cx: &mut HeadlessAppContext, window: AnyWindowHandle, name: &str) {
    // Render again after layout-dependent measurements have settled.
    for _ in 0..3 {
        cx.update_window(window, |_, window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    let root = PathBuf::from(
        std::env::var_os("MONOCODE_UI_SNAPSHOT_DIR").expect("Set a snapshot output directory"),
    );
    std::fs::create_dir_all(&root).unwrap();
    cx.capture_screenshot(window)
        .unwrap()
        .save(root.join(format!("{name}.png")))
        .unwrap();
}
