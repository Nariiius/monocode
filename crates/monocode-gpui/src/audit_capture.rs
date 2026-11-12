//! Opt-in developer capture of the app's own rendered scene. This reads no
//! display pixels or other application windows and is absent from normal builds.
use gpui::{App, AppContext, Window};
pub(crate) fn install(window: &mut Window, cx: &mut App) {
    let Some(root) = std::env::var_os("MONOCODE_UI_AUDIT_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    install_at(root, window, cx);
}

pub(crate) fn install_at(root: std::path::PathBuf, window: &mut Window, cx: &mut App) {
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let mut last = String::new();
        let mut last_action = String::new();
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(80))
                .await;
            if let Ok(action) = std::fs::read_to_string(root.join("action.request"))
                && action != last_action
            {
                last_action = action.clone();
                let _ = cx.update_window(handle, |view, window, cx| {
                    if let Ok(shell) = view.downcast::<crate::shell::Shell>() {
                        shell.update(cx, |shell, cx| {
                            shell.audit_action(action.trim(), window, cx)
                        });
                    }
                });
            }
            let Ok(request) = std::fs::read_to_string(root.join("capture.request")) else {
                continue;
            };
            let request = request.trim();
            if request == last
                || request.is_empty()
                || request.len() > 100
                || !request
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            {
                continue;
            }
            last = request.into();
            let capture = cx.update_window(handle, |_, window, cx| {
                window.refresh();
                let _ = window.draw(cx);
                window.render_to_image()
            });
            let path = root.join(format!("{request}.png"));
            match capture {
                Ok(Ok(image)) => {
                    let work = cx
                        .background_executor()
                        .spawn(async move { image.save(path).map_err(|e| e.to_string()) });
                    if let Err(error) = work.await {
                        eprintln!("UI audit capture: {error}");
                    }
                }
                Ok(Err(error)) => eprintln!("UI audit capture: {error}"),
                Err(_) => break,
            }
        }
    })
    .detach();
}
