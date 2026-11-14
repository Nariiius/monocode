use super::*;
use crate::explorer::DraggedFile;
use gpui::ExternalPaths;

impl Conversation {
    /// Like the session drop region, accepts files over the transcript as well
    /// as the input. Both sources go through the same attachment validation.
    pub(super) fn attachment_drop_target(
        &mut self,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        if !cx.has_active_drag() {
            self.file_drag = false;
        }
        div()
            .id(id)
            .key_context("Session")
            .relative()
            .child(self.completion.read(cx).container_probe())
            .on_drag_move::<ExternalPaths>(cx.listener(
                |this, event: &gpui::DragMoveEvent<ExternalPaths>, _, cx| {
                    this.set_file_drag(event.bounds.contains(&event.event.position), cx);
                },
            ))
            .on_drag_move::<DraggedFile>(cx.listener(
                |this, event: &gpui::DragMoveEvent<DraggedFile>, _, cx| {
                    this.set_file_drag(event.bounds.contains(&event.event.position), cx);
                },
            ))
            .on_file_drop_exit(cx.listener(|this, _, _, cx| this.set_file_drag(false, cx)))
            .on_mouse_exit(cx.listener(|this, _, _, cx| this.set_file_drag(false, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.set_file_drag(false, cx)),
            )
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.file_drag {
                    cx.stop_active_drag(window);
                    this.set_file_drag(false, cx);
                    cx.stop_propagation();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.set_file_drag(false, cx);
                if paths.paths().is_empty() {
                    this.attachment_error = Some(
                        "This drag did not provide a file. Save the image, then drag the saved file here."
                            .into(),
                    );
                    cx.notify();
                } else {
                    this.add_dropped_paths(paths.paths().to_vec(), window, cx);
                }
                window.focus(&this.input.focus_handle(cx), cx);
            }))
            .on_drop(cx.listener(|this, file: &DraggedFile, window, cx| {
                this.set_file_drag(false, cx);
                this.add_dropped_paths(vec![file.0.clone()], window, cx);
                window.focus(&this.input.focus_handle(cx), cx);
            }))
    }

    pub(crate) fn drop_session_context(
        &mut self,
        id: i64,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.completion.read(cx).composer_contains(position) {
            return false;
        }
        self.insert_context_mention(&format!("@session/{id}"), window, cx);
        true
    }

    fn insert_context_mention(
        &mut self,
        mention: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.input.update(cx, |input, cx| {
            let end = input.content.len();
            let text = format!(
                "{}{} ",
                if end > 0 && !input.content.ends_with(char::is_whitespace) {
                    " "
                } else {
                    ""
                },
                mention
            );
            input.replace_completion(end..end, &text, window, cx);
        });
        window.focus(&self.input.focus_handle(cx), cx);
    }

    fn add_dropped_paths(
        &mut self,
        paths: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut files = Vec::new();
        for path in paths {
            if path.is_dir() {
                let path = path.canonicalize().unwrap_or(path);
                let relative = path.strip_prefix(self.execution_cwd()).unwrap_or(&path);
                let relative = if relative.as_os_str().is_empty() {
                    std::path::Path::new(".")
                } else {
                    relative
                };
                let mention =
                    monocode_core::composer::mention_text(&format!("{}/", relative.display()));
                self.insert_context_mention(&mention, window, cx);
            } else {
                files.push(path);
            }
        }
        if !files.is_empty() {
            self.add_attachments(files, cx);
        }
    }

    fn set_file_drag(&mut self, over: bool, cx: &mut Context<Self>) {
        if self.file_drag != over {
            self.file_drag = over;
            cx.notify();
        }
    }

    pub(super) fn attachment_drop_overlay(&self, radius: f32) -> Option<AnyElement> {
        self.file_drag.then(|| {
            div()
                .absolute()
                .inset_0()
                .rounded(px(radius))
                .bg(accent_color().opacity(0.08))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(content(0.7))
                .child("Drop files or folders to add context")
                .into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn dropped_folders_preserve_the_draft_and_reference_the_project_root(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "monocode-folder-drop-{}",
            monocode_core::mono::new_id()
        ));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::create_dir(root.as_path().join("my folder")).unwrap();
        let store = monocode_core::store::Store::open(std::path::Path::new(":memory:")).unwrap();
        let summary = store
            .create("codex", root.as_path().to_str().unwrap())
            .unwrap();
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, Arc::new(std::sync::Mutex::new(store)), cx))
            })
            .unwrap()
        });
        window
            .update(cx, |chat, window, cx| {
                chat.input
                    .update(cx, |input, cx| input.set_text("Inspect".into(), cx));
                chat.add_dropped_paths(
                    vec![
                        root.as_path().to_path_buf(),
                        root.as_path().join("my folder"),
                    ],
                    window,
                    cx,
                );
                assert_eq!(chat.input.read(cx).content, "Inspect @./ @\"my folder/\" ");
                assert!(chat.attachments.is_empty());
            })
            .unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
