//! Shell side of Floating Capture: button window lifecycle, global
//! hotkeys, screencapture actions, editor window, and send delivery.
use super::*;
use crate::floating_capture::{
    CaptureEditor, CaptureEditorEvent, FloatingButton, FloatingButtonEvent, FloatingCounts,
};
use monocode_core::capture::{self, CaptureMode};
use std::path::PathBuf;
use std::time::Duration;

impl Shell {
    fn floating_root(&self) -> PathBuf {
        let root = locked(&self.store)
            .map(|store| store.discovery_data_dir())
            .unwrap_or_default();
        monocode_core::mesh::resolve_root(&root)
    }

    fn update_floating_counts(&mut self, cx: &mut Context<Self>) {
        let mut counts = FloatingCounts::default();
        for view in self.sessions.values() {
            let (waiting, asking, working) = view.read(cx).floating_counts();
            counts.waiting += usize::from(waiting);
            counts.asking += usize::from(asking);
            counts.working += usize::from(working);
        }
        match cx.try_global::<FloatingCounts>() {
            Some(current) if *current == counts => {}
            _ => cx.set_global(counts),
        }
    }

    /// Render-armed lifecycle: counts (2s), settings/request watch (5s+).
    pub(super) fn arm_floating_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = monocode_core::time::now_ms() as i64;
        if now - self.floating_last_counts_ms >= 2_000 {
            self.floating_last_counts_ms = now;
            self.update_floating_counts(cx);
            self.persist_floating_button_position(window, cx);
        }
        if now - self.floating_last_check_ms < 5_000 {
            return;
        }
        self.floating_last_check_ms = now;
        let root = self.floating_root();
        let settings = capture::load_settings(&root);
        if settings.enabled {
            if self.floating_window.is_none() {
                self.open_floating_button(window, cx);
                self.register_floating_hotkeys(window, cx);
            }
            if let Some(mode) = capture::take_request(&root) {
                self.run_capture_mode(mode, window, cx);
            }
        } else if self.floating_window.is_some() {
            self.close_floating_button(cx);
        }
        // Prune a closed editor handle.
        if let Some(handle) = &self.capture_editor_window {
            if handle.update(cx, |_, _, _| {}).is_err() {
                self.capture_editor_window = None;
            }
        }
    }

    fn persist_floating_button_position(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(handle) = &self.floating_window else {
            return;
        };
        let Ok(bounds) = handle.update(cx, |_, window, _| window.bounds()) else {
            return;
        };
        let root = self.floating_root();
        let mut settings = capture::load_settings(&root);
        let x = f32::from(bounds.origin.x);
        let y = f32::from(bounds.origin.y);
        if settings
            .button_x
            .map(|v| (v - x).abs() > 1.0)
            .unwrap_or(true)
            || settings
                .button_y
                .map(|v| (v - y).abs() > 1.0)
                .unwrap_or(true)
        {
            settings.button_x = Some(x);
            settings.button_y = Some(y);
            let _ = capture::save_settings(&root, &settings);
        }
    }

    fn open_floating_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.floating_window.is_some() {
            return;
        }
        let settings = capture::load_settings(&self.floating_root());
        let display = cx.primary_display();
        let size = gpui::size(px(52.), px(52.));
        let bounds = match &display {
            Some(display) => {
                let area = display.visible_bounds();
                let (x, y) = match (settings.button_x, settings.button_y) {
                    (Some(x), Some(y)) => (px(x), px(y)),
                    _ => (
                        area.origin.x + area.size.width - size.width - px(16.),
                        area.origin.y + area.size.height - size.height - px(16.),
                    ),
                };
                gpui::Bounds {
                    origin: gpui::point(x, y),
                    size,
                }
            }
            None => gpui::Bounds::centered(None, size, cx),
        };
        let improved = cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                display_id: display.map(|d| d.id()),
                kind: gpui::WindowKind::PopUp,
                titlebar: None,
                is_resizable: false,
                is_minimizable: false,
                focus: false,
                window_background: gpui::WindowBackgroundAppearance::Transparent,
                app_id: Some("dev.usemono.floating-capture".into()),
                ..Default::default()
            },
            move |window, cx| {
                #[cfg(all(target_os = "macos", not(test)))]
                crate::traffic_lights::floating_panel(window, false);
                cx.new(|cx| FloatingButton::new(cx))
            },
        );
        match improved {
            Ok(handle) => {
                let view = handle.update(cx, |_, _, cx| cx.entity()).unwrap();
                self.app_view_events.push(cx.subscribe_in(
                    &view,
                    window,
                    |this, _, event: &FloatingButtonEvent, window, cx| {
                        if matches!(event, FloatingButtonEvent::OpenPrompt) {
                            this.open_capture_editor(Vec::new(), window, cx);
                        }
                    },
                ));
                self.floating_window = Some(handle);
            }
            Err(_) => {}
        }
    }

    fn close_floating_button(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.floating_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        self.floating_hotkeys.clear();
        if let Some(handle) = self.capture_editor_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn register_floating_hotkeys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(all(target_os = "macos", not(test)))]
        {
            if !self.floating_hotkeys.is_empty() {
                return;
            }
            use crate::quick_composer::hotkey::Registration;
            for (shortcut, id, mode) in [
                ("cmd-ctrl-shift-s", 2u32, CaptureMode::Prompt),
                ("cmd-ctrl-shift-a", 3, CaptureMode::Area),
                ("cmd-ctrl-shift-space", 4, CaptureMode::App),
                ("cmd-ctrl-shift-f", 5, CaptureMode::Screen),
                ("cmd-ctrl-shift-t", 6, CaptureMode::Prompt),
            ] {
                let Ok((registration, receiver)) = Registration::new_with_id(shortcut, id) else {
                    continue;
                };
                self.floating_hotkeys.push(registration);
                cx.spawn(async move |this, cx| {
                    while receiver.recv().await.is_ok() {
                        let _ = this.update_in(cx, |this, window, cx| match mode {
                            CaptureMode::Prompt => this.open_capture_editor(Vec::new(), window, cx),
                            other => this.run_capture_mode(other, window, cx),
                        });
                    }
                })
                .detach();
            }
        }
        let _ = window;
    }

    pub(super) fn run_capture_mode(
        &mut self,
        mode: CaptureMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match mode {
            CaptureMode::Prompt => self.open_capture_editor(Vec::new(), window, cx),
            CaptureMode::Area | CaptureMode::App => {
                self.capture_with_screencapture(true, window, cx)
            }
            CaptureMode::Screen => self.capture_with_screencapture(false, window, cx),
        }
    }

    fn capture_with_screencapture(
        &mut self,
        interactive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The button steps aside so it never lands in the shot.
        if let Some(handle) = self.floating_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        let stamp = monocode_core::mono::new_id();
        let incoming = std::env::temp_dir()
            .join("monocode-floating-capture")
            .join(format!("capture-{stamp}.png"));
        let work = cx.background_executor().spawn({
            let path = incoming.clone();
            async move {
                std::fs::create_dir_all(path.parent().unwrap_or(&path))
                    .map_err(|e| e.to_string())?;
                std::thread::sleep(Duration::from_millis(200));
                let mut command = std::process::Command::new("/usr/sbin/screencapture");
                if interactive {
                    command.args(["-i", "-x", "-t", "png"]);
                } else {
                    command.args(["-x", "-t", "png"]);
                }
                let output = command
                    .arg(&path)
                    .output()
                    .map_err(|e| format!("Could not take a screenshot: {e}"))?;
                if path.is_file() {
                    return Ok(Some(path));
                }
                let error = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                if !output.status.success() && !error.is_empty() {
                    return Err(error);
                }
                Ok(None)
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Button returns (settings still enabled).
                if capture::load_settings(&this.floating_root()).enabled {
                    this.open_floating_button(window, cx);
                }
                match result {
                    Ok(Some(path)) => {
                        let saved = Self::save_capture_copy(&path);
                        if let Some(editor) = &this.capture_editor_window {
                            let _ = editor.update(cx, |editor, _, cx| editor.add_image(saved, cx));
                        } else {
                            this.open_capture_editor(vec![saved], window, cx);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        if let Some(editor) = &this.capture_editor_window {
                            let _ = editor.update(cx, |editor, _, cx| {
                                editor.set_status(format!("Capture failed: {error}"), cx)
                            });
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_capture_copy(path: &std::path::Path) -> PathBuf {
        let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
            return path.to_path_buf();
        };
        let dir = capture::screenshots_dir(&home);
        if std::fs::create_dir_all(&dir).is_err() {
            return path.to_path_buf();
        }
        let dest = dir.join(format!(
            "monocode-capture-{}.png",
            monocode_core::mono::new_id()
        ));
        match std::fs::copy(path, &dest) {
            Ok(_) => dest,
            Err(_) => path.to_path_buf(),
        }
    }

    pub(super) fn open_capture_editor(
        &mut self,
        images: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(handle) = &self.capture_editor_window {
            for image in images {
                let _ = handle.update(cx, |editor, _, cx| editor.add_image(image, cx));
            }
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            return;
        }
        let mut targets: Vec<(i64, String)> = self
            .session_summaries
            .values()
            .map(|summary| (summary.id, summary.title.clone()))
            .collect();
        targets.sort_by_key(|(id, _)| std::cmp::Reverse(*id));
        targets.truncate(20);
        // Titles repeat across sessions; disambiguate with the id.
        let targets: Vec<(i64, String)> = targets
            .into_iter()
            .map(|(id, title)| (id, format!("{title} (#{id})")))
            .collect();
        let display = cx.primary_display();
        let size = gpui::size(px(760.), px(640.));
        let bounds = match &display {
            Some(display) => {
                let area = display.visible_bounds();
                gpui::Bounds {
                    origin: gpui::point(
                        area.origin.x + (area.size.width - size.width) / 2.,
                        area.origin.y + area.size.height * 0.12,
                    ),
                    size,
                }
            }
            None => gpui::Bounds::centered(None, size, cx),
        };
        let default_target = self.workspace.active;
        let handle = cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                display_id: display.map(|d| d.id()),
                kind: gpui::WindowKind::PopUp,
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some("Floating Capture".into()),
                    ..Default::default()
                }),
                is_resizable: true,
                window_background: crate::theme::window_backdrop(true),
                app_id: Some("dev.usemono.floating-capture-editor".into()),
                ..Default::default()
            },
            move |window, cx| {
                #[cfg(all(target_os = "macos", not(test)))]
                crate::traffic_lights::floating_panel(window, true);
                let view = cx.new(|cx| CaptureEditor::new(images, targets, default_target, cx));
                view.update(cx, |view, cx| {
                    window.focus(&view.prompt.focus_handle(cx), cx)
                });
                view
            },
        );
        match handle {
            Ok(handle) => {
                let view = handle.update(cx, |_, _, cx| cx.entity()).unwrap();
                self.app_view_events.push(cx.subscribe_in(
                    &view,
                    window,
                    |this, _, event: &CaptureEditorEvent, window, cx| match event {
                        CaptureEditorEvent::Send { text, paths, to } => {
                            this.handle_capture_send(text.clone(), paths.clone(), *to, window, cx)
                        }
                        CaptureEditorEvent::CaptureMore => {
                            this.run_capture_mode(CaptureMode::Area, window, cx)
                        }
                    },
                ));
                self.capture_editor_window = Some(handle);
            }
            Err(_) => {}
        }
    }

    fn handle_capture_send(
        &mut self,
        text: String,
        paths: Vec<PathBuf>,
        to: Option<i64>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = to.or(self.workspace.active);
        let Some(target) = target else {
            if let Some(editor) = &self.capture_editor_window {
                let _ = editor.update(cx, |editor, _, cx| {
                    editor.set_status("No session to send to".into(), cx)
                });
            }
            return;
        };
        let Some(view) = self.sessions.get(&target).cloned() else {
            if let Some(editor) = &self.capture_editor_window {
                let _ = editor.update(cx, |editor, _, cx| {
                    editor.set_status("Target session is gone".into(), cx)
                });
            }
            return;
        };
        view.update(cx, |view, cx| {
            view.enqueue_prompt_with_images(text.clone(), paths.clone(), cx)
        });
        let root = self.floating_root();
        let _ = capture::append_record(
            &root,
            &capture::Record {
                id: monocode_core::mono::new_id(),
                image_path: paths
                    .first()
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                prompt: text,
                to_session: Some(target),
                created_at: monocode_core::time::now_ms() as i64,
            },
        );
        if let Some(handle) = self.capture_editor_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        cx.notify();
    }
}
