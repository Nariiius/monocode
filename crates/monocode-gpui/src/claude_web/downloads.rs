//! Website downloads are retained in this account's private profile.
use super::*;
use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize)]
struct Saved {
    name: String,
    state: String,
}
#[derive(Clone)]
struct Entry {
    key: Option<usize>,
    name: String,
    state: String,
}
pub(super) struct Downloads {
    directory: PathBuf,
    entries: Vec<Entry>,
    pub open: bool,
}
impl Downloads {
    pub(super) fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn new(directory: PathBuf) -> Self {
        let entries = (|| {
            let path = directory.join(".monocode-downloads.json");
            if std::fs::metadata(&path).ok()?.len() > 256 * 1024 {
                return None;
            }
            let saved: Vec<Saved> =
                serde_json::from_slice(&monocode_core::documents::read(&path).ok()?).ok()?;
            Some(
                saved
                    .into_iter()
                    .take(100)
                    .filter(|s| valid_name(&s.name))
                    .map(|s| Entry {
                        key: None,
                        name: s.name,
                        state: if s.state == "Downloading" {
                            "Interrupted".into()
                        } else {
                            s.state.chars().take(300).collect()
                        },
                    })
                    .collect(),
            )
        })()
        .unwrap_or_default();
        Self {
            directory,
            entries,
            open: false,
        }
    }
    pub fn update(&mut self, key: usize, path: &Path, state: &str) {
        let state = state.chars().take(300).collect::<String>();
        if state == "Downloading" {
            // WebKit identifies live downloads by an object address. A later
            // download can reuse that address after the old object is released.
            // Its validated destination, rather than a saved address, identifies
            // the new file in this account's history.
            if path.parent() != Some(self.directory.as_path()) {
                return;
            }
            let Some(name) = path
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| valid_name(n))
            else {
                return;
            };
            if self
                .entries
                .iter()
                .any(|entry| entry.key == Some(key) && entry.name == name)
            {
                return;
            }
            for entry in self
                .entries
                .iter_mut()
                .filter(|entry| entry.key == Some(key))
            {
                entry.key = None;
                if entry.state == "Downloading" {
                    entry.state = "Interrupted".into();
                }
            }
            self.entries.insert(
                0,
                Entry {
                    key: Some(key),
                    name: name.into(),
                    state,
                },
            );
            self.entries.truncate(100);
        } else if let Some(entry) = self.entries.iter_mut().find(|entry| entry.key == Some(key)) {
            // Completion, cancellation and errors release the native object.
            // Never retain its address as a cancellable handle for saved files.
            entry.state = state;
            entry.key = None;
        } else {
            return;
        }
        let _ = self.save();
    }
    fn save(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.directory).map_err(|e| e.to_string())?;
        let saved = self
            .entries
            .iter()
            .map(|e| Saved {
                name: e.name.clone(),
                state: e.state.clone(),
            })
            .collect::<Vec<_>>();
        let bytes = serde_json::to_vec(&saved).map_err(|e| e.to_string())?;
        let temporary = self.directory.join(format!(
            ".monocode-downloads-{}.tmp",
            monocode_core::mono::new_id()
        ));
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        use std::io::Write;
        options
            .open(&temporary)
            .and_then(|mut f| f.write_all(&bytes))
            .map_err(|e| e.to_string())?;
        let result = std::fs::rename(&temporary, self.directory.join(".monocode-downloads.json"));
        if result.is_err() {
            let _ = std::fs::remove_file(temporary);
        }
        result.map_err(|e| e.to_string())
    }
}
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 1024
        && !matches!(name, "." | "..")
        && !name.contains(['/', '\\', '\0'])
}
impl WebView {
    pub(super) fn downloads_view(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        if !self.downloads.open {
            return None;
        }
        let mut body = div()
            .id("claude-web-downloads")
            .w_full()
            .max_h(px(240.))
            .overflow_y_scroll()
            .px_3()
            .py_2()
            .flex()
            .flex_col()
            .gap_2()
            .border_b_1()
            .border_color(content(0.08));
        if self.downloads.entries.is_empty() {
            body = body.child(div().text_size(px(12.)).text_color(content(0.5)).child(
                "Use the website's Download action. Saved files appear here for this account.",
            ));
        }
        for (index, entry) in self.downloads.entries.iter().enumerate() {
            let key = entry.key;
            let path = self.downloads.directory.join(&entry.name);
            let available = entry.state == "Complete" || entry.state == "Saved";
            body = body.child(
                div()
                    .id(("claude-web-download-row", index))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.))
                            .child(entry.name.clone())
                            .child(div().text_color(content(0.5)).child(entry.state.clone())),
                    )
                    .when(available, |d| {
                        d.child(
                            icon_button(
                                "claude-web-download-reveal",
                                "Reveal saved download",
                                "folder",
                            )
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    let path = path.clone();
                                    let work = cx.background_executor().spawn(async move {
                                        monocode_core::files::reveal_path(&path)
                                    });
                                    cx.spawn(async move |this, cx| {
                                        if let Err(e) = work.await {
                                            let _ = this.update(cx, |this, cx| {
                                                this.status = e;
                                                cx.notify();
                                            });
                                        }
                                    })
                                    .detach();
                                },
                            )),
                        )
                    })
                    .when(entry.state == "Downloading" && key.is_some(), |d| {
                        d.child(
                            icon_button("claude-web-download-stop", "Cancel download", "close")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(key) = key {
                                        this.page.read(cx).cancel_download(key);
                                        this.downloads.update(key, Path::new(""), "Cancelled");
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            );
        }
        Some(body.into_any_element())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn downloads_remain_account_scoped_and_restore_without_live_handles() {
        let root = std::env::temp_dir().join(format!(
            "monocode-web-downloads-{}",
            monocode_core::mono::new_id()
        ));
        let a = root.join("a");
        let b = root.join("b");
        let mut downloads = Downloads::new(a.clone());
        downloads.update(7, &a.join("report.csv"), "Downloading");
        downloads.update(7, Path::new(""), "Complete");
        downloads.update(8, &b.join("other.csv"), "Complete");
        assert_eq!(downloads.entries.len(), 1);
        let restored = Downloads::new(a);
        assert_eq!(restored.entries[0].name, "report.csv");
        assert_eq!(restored.entries[0].state, "Complete");
        assert!(restored.entries[0].key.is_none());
        assert!(Downloads::new(b).entries.is_empty());
        assert!(!valid_name("../escape"));
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn released_download_handles_can_be_reused_without_losing_saved_files() {
        let root = std::env::temp_dir().join(format!(
            "monocode-web-download-reuse-{}",
            monocode_core::mono::new_id()
        ));
        let mut downloads = Downloads::new(root.clone());
        downloads.update(7, &root.join("first.csv"), "Downloading");
        downloads.update(7, Path::new(""), "Complete");
        assert!(downloads.entries[0].key.is_none());
        downloads.update(7, &root.join("second.csv"), "Downloading");
        assert_eq!(downloads.entries.len(), 2);
        assert_eq!(downloads.entries[0].name, "second.csv");
        assert_eq!(downloads.entries[0].key, Some(7));
        assert_eq!(downloads.entries[1].name, "first.csv");
        assert_eq!(downloads.entries[1].state, "Complete");
        assert!(downloads.entries[1].key.is_none());
        downloads.update(7, Path::new(""), "Complete");
        assert!(
            downloads
                .entries
                .iter()
                .all(|entry| entry.key.is_none() && entry.state == "Complete")
        );
        let restored = Downloads::new(root.clone());
        assert_eq!(
            restored
                .entries
                .iter()
                .map(|entry| entry.name.as_str())
                .collect::<Vec<_>>(),
            vec!["second.csv", "first.csv"]
        );
        assert!(restored.entries.iter().all(|entry| entry.key.is_none()));
        assert_eq!(
            restored
                .entries
                .iter()
                .map(|entry| restored.directory.join(&entry.name))
                .collect::<Vec<_>>(),
            vec![root.join("second.csv"), root.join("first.csv")]
        );
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn cancelling_and_replacing_live_handles_preserves_the_previous_entries() {
        let root = std::env::temp_dir().join(format!(
            "monocode-web-download-cancel-{}",
            monocode_core::mono::new_id()
        ));
        let mut downloads = Downloads::new(root.clone());
        downloads.update(7, &root.join("cancelled.csv"), "Downloading");
        downloads.update(7, Path::new(""), "Cancelled");
        assert!(downloads.entries[0].key.is_none());
        downloads.update(7, &root.join("interrupted.csv"), "Downloading");
        downloads.update(7, &root.join("latest.csv"), "Downloading");
        assert_eq!(downloads.entries.len(), 3);
        assert_eq!(downloads.entries[0].key, Some(7));
        assert_eq!(downloads.entries[1].state, "Interrupted");
        assert!(downloads.entries[1].key.is_none());
        assert_eq!(downloads.entries[2].state, "Cancelled");
        assert!(downloads.entries[2].key.is_none());
        downloads.update(7, Path::new(""), "Network failure");
        assert!(downloads.entries.iter().all(|entry| entry.key.is_none()));
        assert_eq!(downloads.entries[0].name, "latest.csv");
        assert_eq!(downloads.entries[0].state, "Network failure");
        let _ = std::fs::remove_dir_all(root);
    }
}
