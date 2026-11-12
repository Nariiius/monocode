//! Export completed website downloads into the requesting project's chat folder.
use super::*;

#[derive(Default)]
pub(super) struct Transfer {
    count: Option<usize>,
    index: usize,
    started: Option<Instant>,
    pub waiting: Option<Instant>,
    download: Option<(usize, PathBuf)>,
    saving: bool,
    pub summary: String,
}
impl Transfer {
    pub(super) fn is_file(&self, index: usize) -> bool {
        self.index == index
    }
    pub(super) fn download_error(&mut self, error: String) {
        self.advance(Err(error));
    }
    pub(super) fn download_response(&mut self, value: &Value) {
        if value["downloadStarted"] != true && self.download.is_none() {
            self.waiting = None;
        }
    }
    fn advance(&mut self, result: Result<PathBuf, String>) {
        match result {
            Ok(path) => {
                let label = path.file_name().unwrap().to_string_lossy();
                let url = path
                    .to_string_lossy()
                    .chars()
                    .fold(String::new(), |mut s, c| {
                        if c.is_whitespace()
                            || matches!(c, '(' | ')' | '[' | ']' | '%' | '#' | '?' | ':' | '\\')
                        {
                            for byte in c.to_string().bytes() {
                                s.push_str(&format!("%{byte:02X}"));
                            }
                        } else {
                            s.push(c);
                        }
                        s
                    });
                self.summary.push_str(&format!(
                    "\n\nSaved file: [{}]({url})",
                    label.replace(['[', ']'], "")
                ));
            }
            Err(error) => self.summary.push_str(&format!(
                "\n\nFile could not be saved: {}",
                error.replace(['\n', '\r'], " ")
            )),
        }
        self.index += 1;
        self.started = None;
        self.waiting = None;
        self.download = None;
        self.saving = false;
    }
}
impl WebView {
    /// Returns true while file handoff still needs time. Reply delivery waits
    /// for the files, so another queued chat cannot steal their destination.
    pub(super) fn save_generated_files(&mut self, value: &Value, cx: &mut Context<Self>) -> bool {
        let active = self.active.as_mut().unwrap();
        let files = &mut active.files;
        let count = *files
            .count
            .get_or_insert_with(|| value["generatedFileCount"].as_u64().unwrap_or(0) as usize);
        if files.index >= count {
            return false;
        }
        let started = *files.started.get_or_insert_with(Instant::now);
        if started.elapsed() > Duration::from_secs(30) {
            files.advance(Err("Qwen did not expose a working file download control. Open the file in Web chat to retry.".into()));
            return true;
        }
        files.waiting = Some(Instant::now());
        let input = json!({"nonce":active.nonce,"expectedUrl":active.bound,"assistantId":value["assistantId"],"index":files.index});
        self.status = "Saving Qwen's generated files…".into();
        self.issue("download_file", input, cx);
        true
    }
    pub(super) fn generated_download(
        &mut self,
        key: usize,
        path: &Path,
        state: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let files = &mut active.files;
        if state == "Downloading"
            && files.waiting.is_some()
            && files.download.is_none()
            && path.parent() == Some(self.downloads.directory())
        {
            files.download = Some((key, path.to_owned()));
            return;
        }
        let Some((expected, source)) = &files.download else {
            return;
        };
        if *expected != key || files.saving {
            return;
        }
        if state != "Complete" {
            files.advance(Err(state.to_owned()));
            return;
        }
        let source = source.clone();
        let cwd = active.call.request.cwd.clone();
        let Some(chat) = active
            .bound
            .as_deref()
            .and_then(|url| url.trim_end_matches('/').rsplit('/').next())
            .map(|id| {
                if id == "guest" {
                    // The request identity isolates guest files without claiming
                    // the transient website URL can be reopened.
                    let n = &active.nonce;
                    if n.len() == 32 && n.bytes().all(|b| b.is_ascii_hexdigit()) {
                        format!(
                            "{}-{}-{}-{}-{}",
                            &n[..8],
                            &n[8..12],
                            &n[12..16],
                            &n[16..20],
                            &n[20..]
                        )
                    } else {
                        String::new()
                    }
                } else {
                    id.to_owned()
                }
            })
        else {
            return;
        };
        let nonce = active.nonce.clone();
        files.saving = true;
        let task = cx
            .background_executor()
            .spawn(async move { save_download(&source, &cwd, &chat) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(active) = this.active.as_mut().filter(|a| a.nonce == nonce)
                    && active
                        .files
                        .download
                        .as_ref()
                        .is_some_and(|(k, _)| *k == key)
                {
                    active.files.advance(result);
                    cx.notify();
                }
            });
        })
        .detach();
    }
    pub(super) fn poll_generated_download(&mut self, cx: &mut Context<Self>) {
        let Some(active) = &mut self.active else {
            return;
        };
        if active
            .files
            .waiting
            .is_some_and(|start| start.elapsed() > Duration::from_secs(120))
            && !active.files.saving
        {
            if let Some((key, _)) = &active.files.download {
                self.page.read(cx).cancel_download(*key);
            }
            active.files.advance(Err("The download did not finish within two minutes. The previous saved version was kept.".into()));
        }
    }
}

fn save_download(source: &Path, cwd: &Path, chat: &str) -> Result<PathBuf, String> {
    uuid_id(chat).ok_or("Invalid generated-file chat identity")?;
    // WebKit's private staging name is <32 hex ID>-<suggested filename>.
    let staged = source
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Missing download filename")?;
    let name = staged
        .get(33..)
        .filter(|_| {
            staged.as_bytes().get(32) == Some(&b'-')
                && staged[..32].bytes().all(|b| b.is_ascii_hexdigit())
        })
        .filter(|name| {
            !name.is_empty()
                && !name.starts_with('.')
                && !name.contains(['/', '\\', '\0'])
                && !name.chars().any(char::is_control)
        })
        .ok_or("Invalid generated-file filename")?;
    let mut directory = cwd.canonicalize().map_err(|e| e.to_string())?;
    for component in ["Qwen Files", chat] {
        directory.push(component);
        match std::fs::create_dir(&directory) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.to_string()),
        }
        let meta = std::fs::symlink_metadata(&directory).map_err(|e| e.to_string())?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err("The generated-file folder must be a normal directory".into());
        }
    }
    let target = directory.join(name);
    let temporary = directory.join(format!(".monocode-{}.tmp", monocode_core::mono::new_id()));
    let result = (|| {
        let mut input = std::fs::File::open(source).map_err(|e| e.to_string())?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut output = options.open(&temporary).map_err(|e| e.to_string())?;
        std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
        output.sync_all().map_err(|e| e.to_string())?;
        std::fs::rename(&temporary, &target).map_err(|e| e.to_string())?;
        Ok(target)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    const CHAT: &str = "52bf4993-a570-4b23-9779-310c1b2aa001";
    const OTHER: &str = "52bf4993-a570-4b23-9779-310c1b2aa002";
    fn root() -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("qwen-generated-{}", monocode_core::mono::new_id()));
        std::fs::create_dir_all(&path).unwrap();
        path.canonicalize().unwrap()
    }
    fn staged(root: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = root.join(format!("{}-{name}", monocode_core::mono::new_id()));
        std::fs::write(&path, bytes).unwrap();
        path
    }
    #[test]
    fn updates_replace_only_the_same_chats_file_and_keep_binary_bytes() {
        let root = root();
        let source = staged(&root, "report (final).pdf", &[0, 255, 12, 128]);
        let a = save_download(&source, &root, CHAT).unwrap();
        let b = save_download(&source, &root, OTHER).unwrap();
        assert_eq!(
            a,
            root.join("Qwen Files")
                .join(CHAT)
                .join("report (final).pdf")
        );
        std::fs::write(&source, b"updated").unwrap();
        assert_eq!(save_download(&source, &root, CHAT).unwrap(), a);
        assert_eq!(std::fs::read(&a).unwrap(), b"updated");
        assert_eq!(std::fs::read(&b).unwrap(), [0, 255, 12, 128]);
        let mut transfer = Transfer::default();
        transfer.advance(Ok(a.clone()));
        let link = transfer
            .summary
            .split("](")
            .nth(1)
            .unwrap()
            .trim_end_matches(')');
        assert_eq!(
            crate::file_editor::file_location(link, "").0,
            a.to_string_lossy()
        );
        std::fs::remove_file(source.clone()).unwrap();
        assert!(save_download(&source, &root, CHAT).is_err());
        assert_eq!(std::fs::read(&a).unwrap(), b"updated");
        assert_eq!(std::fs::read_dir(a.parent().unwrap()).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn invalid_identity_and_unsafe_names_do_not_write_project_files() {
        let root = root();
        let source = staged(&root, "report.md", b"hello");
        assert!(save_download(&source, &root, "../outside").is_err());
        for name in [".hidden", "..", "file\\outside", "bad\nname"] {
            let source = staged(&root, name, b"hello");
            assert!(save_download(&source, &root, CHAT).is_err());
        }
        assert!(!root.join("Qwen Files").exists());
        let _ = std::fs::remove_dir_all(root);
    }
    #[cfg(unix)]
    #[test]
    fn symlinked_export_directory_cannot_redirect_downloads() {
        let root = root();
        let outside = root.join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("Qwen Files")).unwrap();
        let source = staged(&root, "report.md", b"hello");
        assert!(save_download(&source, &root, CHAT).is_err());
        assert_eq!(std::fs::read_dir(outside).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(root);
    }
    #[test]
    fn preview_polling_and_failure_do_not_leave_a_live_transfer_handle() {
        let mut transfer = Transfer {
            waiting: Some(Instant::now()),
            ..Transfer::default()
        };
        transfer.download_response(&json!({"opening":true}));
        assert!(transfer.waiting.is_none());
        transfer.download = Some((7, PathBuf::from("staged")));
        transfer.waiting = Some(Instant::now());
        transfer.download_response(&json!({"opening":true}));
        assert!(transfer.waiting.is_some());
        transfer.download_error("Download failed".into());
        assert!(transfer.waiting.is_none());
        assert!(transfer.download.is_none());
        assert_eq!(transfer.index, 1);
        assert!(transfer.summary.contains("could not be saved"));
    }
}
