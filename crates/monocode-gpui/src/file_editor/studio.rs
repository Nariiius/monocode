//! Document engines live inside the existing file pane, with the same draft,
//! stale-file, save, reload and tab lifecycle as the source editor.
use super::*;
use crate::document_surface::{DocumentSurface, Message};
use base64::Engine;
use monocode_core::documents;
use serde_json::{Value, json};

fn state_root() -> PathBuf {
    #[cfg(test)]
    {
        std::env::temp_dir().join(format!("monocode-document-tests-{}", std::process::id()))
    }
    #[cfg(not(test))]
    {
        crate::data_dir()
    }
}

pub(super) struct State {
    surface: Option<Entity<DocumentSurface>>,
    subscription: Option<Subscription>,
    kind: Option<String>,
    loaded_text: String,
    binary_stamp: Option<(u64, Option<std::time::SystemTime>)>,
    preferences: Value,
    kernel: Option<documents::Kernel>,
    kernel_events: Option<Task<()>>,
    kernel_environment: Option<(String, String)>,
    pub(super) neovim: Option<Entity<crate::terminal::Terminal>>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            surface: None,
            subscription: None,
            kind: None,
            loaded_text: String::new(),
            binary_stamp: None,
            preferences: json!({}),
            kernel: None,
            kernel_events: None,
            kernel_environment: None,
            neovim: None,
        }
    }
}
impl Drop for State {
    fn drop(&mut self) {
        // Kernel shutdown may wait briefly for its child. Closing an editor
        // must leave the app's UI thread free to draw the next tab.
        if let Some(kernel) = self.kernel.take() {
            std::thread::spawn(move || drop(kernel));
        }
    }
}
impl State {
    pub(super) fn available(&self) -> bool {
        self.surface.is_some()
    }
    pub(super) fn is_structured(&self) -> bool {
        matches!(
            self.kind.as_deref(),
            Some("csv" | "tsv" | "ipynb" | "markdown" | "mermaid" | "html" | "merge")
        )
    }
}
fn kind(path: &str) -> Option<&'static str> {
    match PathBuf::from(path)
        .extension()?
        .to_str()?
        .to_ascii_lowercase()
        .as_str()
    {
        "csv" => Some("csv"),
        "tsv" => Some("tsv"),
        "ipynb" => Some("ipynb"),
        "pdf" => Some("pdf"),
        "mmd" | "mermaid" => Some("mermaid"),
        "htm" | "html" => Some("html"),
        "mp3" | "wav" | "m4a" | "aac" | "ogg" | "flac" => Some("audio"),
        _ => None,
    }
}
fn rgba(c: gpui::Hsla) -> String {
    let c: gpui::Rgba = c.into();
    format!(
        "rgba({},{},{},{})",
        (c.r * 255.) as u8,
        (c.g * 255.) as u8,
        (c.b * 255.) as u8,
        c.a
    )
}
pub(crate) fn markup(payload: &Value) -> String {
    let data = payload
        .to_string()
        .replace('<', "\\u003c")
        .replace('&', "\\u0026");
    let ink: gpui::Rgba = content(1.).into();
    let light = ink.r * 0.2126 + ink.g * 0.7152 + ink.b * 0.0722 < 0.5;
    format!(
        "<!doctype html><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline' 'wasm-unsafe-eval' blob:; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; worker-src blob:; media-src data: blob:; frame-src about: data: blob:; connect-src 'none'; base-uri 'none'; form-action 'none'\"><style>:root{{--ink:{};--muted:{};--accent:{};--hover:{};--stroke:{};--background:{};color-scheme:{}}}\n{}</style><main id=app></main><script id=document-data type=application/json>{data}</script><script>{}</script>",
        rgba(content(1.)),
        rgba(content(0.5)),
        rgba(accent_color()),
        rgba(content(0.08)),
        rgba(stroke()),
        rgba(background_base()),
        if light { "light" } else { "dark" },
        include_str!("document-assets/style.css"),
        include_str!("document-assets/app.js").replace("</script", "<\\/script")
    )
}
impl FileEditor {
    pub(super) fn load_editor_preferences(&mut self, cx: &mut Context<Self>) {
        let path = PathBuf::from(&self.path);
        let root = state_root();
        let work = cx
            .background_executor()
            .spawn(async move { documents::state(&root, &path) });
        cx.spawn(async move |this, cx| {
            if let Ok(p) = work.await {
                let _ = this.update(cx, |this, cx| {
                    let size = p["fontSize"].as_f64().unwrap_or(12.5) as f32;
                    this.studio.preferences = p;
                    this.input
                        .update(cx, |input, cx| input.set_editor_font_size(size, cx));
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn save_editor_preferences(&self, cx: &App) {
        let root = state_root();
        let path = PathBuf::from(&self.path);
        let state = self.studio.preferences.clone();
        cx.background_executor()
            .spawn(async move {
                let _ = documents::save_state(&root, &path, &state);
            })
            .detach();
    }
    pub(super) fn editor_options(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut row = div().flex().items_center().gap_1();
        for (label, delta) in [("A−", -1.), ("A+", 1.)] {
            row = row.child(
                div()
                    .id(label)
                    .role(Role::Button)
                    .aria_label(if delta < 0. {
                        "Decrease editor font"
                    } else {
                        "Increase editor font"
                    })
                    .cursor_pointer()
                    .rounded_md()
                    .px_1()
                    .text_size(px(11.))
                    .hover(|d| d.bg(content(0.1)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let size = (this.studio.preferences["fontSize"].as_f64().unwrap_or(12.5)
                            as f32
                            + delta)
                            .clamp(10., 32.);
                        this.studio.preferences["fontSize"] = size.into();
                        this.input
                            .update(cx, |input, cx| input.set_editor_font_size(size, cx));
                        this.save_editor_preferences(cx);
                        cx.notify();
                    })),
            );
        }
        row.child(
            div()
                .id("file-minimap-toggle")
                .role(Role::Button)
                .aria_label("Toggle editor minimap")
                .cursor_pointer()
                .rounded_md()
                .px_1()
                .text_size(px(11.))
                .hover(|d| d.bg(content(0.1)))
                .child("Map")
                .on_click(cx.listener(|this, _, _, cx| {
                    let on = this.studio.preferences["minimap"]
                        .as_bool()
                        .unwrap_or(false);
                    this.studio.preferences["minimap"] = (!on).into();
                    this.save_editor_preferences(cx);
                    cx.notify();
                })),
        )
        .into_any_element()
    }
    pub(super) fn editor_minimap(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.studio.preferences["minimap"] != true {
            return None;
        }
        let input = self.input.read(cx);
        let lines: Vec<_> = input.content.lines().collect();
        let step = (lines.len() / 180).max(1);
        let current = input.cursor_location().0;
        let mut map = div()
            .id("file-minimap")
            .role(Role::Navigation)
            .aria_label("File minimap")
            .w(px(64.))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_between()
            .py_2()
            .px_1()
            .border_l_1()
            .border_color(stroke());
        for (at, line) in lines.iter().enumerate().step_by(step).take(181) {
            let line_number = at + 1;
            let active = current >= line_number && current < line_number + step;
            map = map.child(
                div()
                    .id(("minimap-line", at))
                    .aria_label(format!("Go to line {line_number}"))
                    .cursor_pointer()
                    .h(px(3.))
                    .w_full()
                    .hover(|d| d.bg(content(0.1)))
                    .child(
                        div()
                            .h(px(2.))
                            .w(px((line.len() as f32 * 0.6).clamp(3., 54.)))
                            .bg(if active {
                                accent_color()
                            } else {
                                content(0.18)
                            }),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.navigate(line_number, 1, cx);
                        window.focus(&this.input.focus_handle(cx), cx);
                    })),
            );
        }
        Some(map.into_any_element())
    }
    pub(super) fn current_source(&self, cx: &App) -> String {
        if self.preview && self.studio.available() {
            self.studio.loaded_text.clone()
        } else {
            self.input.read(cx).content.to_string()
        }
    }
    pub(super) fn hide_studio(&self, cx: &App) {
        if let Some(s) = &self.studio.surface {
            s.read(cx).hide();
        }
    }
    pub(super) fn studio_view(&self) -> Option<Entity<DocumentSurface>> {
        if self.preview && self.studio.neovim.is_none() {
            self.studio.surface.clone()
        } else {
            None
        }
    }
    pub(super) fn has_native_studio_view(&self) -> bool {
        self.studio_view().is_some()
    }
    pub(super) fn is_native_studio_focused(&self, window: &Window, cx: &App) -> bool {
        self.studio_view()
            .is_some_and(|surface| surface.read(cx).is_native_focused(window))
    }
    pub(super) fn load_studio(&mut self, force: bool, cx: &mut Context<Self>) -> bool {
        let Some(kind) = kind(&self.path) else {
            return false;
        };
        if monocode_core::files::remote::is_remote(std::path::Path::new(&self.path)) {
            return false;
        }
        self.loading = true;
        let path = PathBuf::from(&self.path);
        let root = state_root();
        let old_stamp = self.studio.binary_stamp;
        let loaded = self.studio.surface.is_some();
        let dirty = self.dirty;
        let work=cx.background_executor().spawn(async move {
            let meta=std::fs::metadata(&path).map_err(|e|e.to_string())?;let stamp=(meta.len(),meta.modified().ok());
            if !force&&loaded&&old_stamp==Some(stamp){return Ok(None);}
            if dirty&&!force{return Err("The file changed on disk. Your draft is retained.".into());}
            let bytes=documents::read(&path)?;let state=documents::state(&root,&path).unwrap_or_else(|_|json!({}));
            let mut payload=json!({"kind":kind,"path":path.to_string_lossy(),"state":state,"python":documents::python().map(|p|p.to_string_lossy().into_owned())});
            let mut doc=None;
            match kind {
                "pdf"|"audio"=>{payload["base64"]=base64::engine::general_purpose::STANDARD.encode(&bytes).into();let ext=path.extension().and_then(|p|p.to_str()).unwrap_or_default();payload["mime"]=format!("audio/{}",if ext=="mp3"{"mpeg"}else{ext}).into();}
                _=>{
                    let text=String::from_utf8(bytes.clone()).map_err(|_|"Document is not UTF-8")?;
                    if kind=="ipynb" {documents::notebook(&text)?;}
                    else if kind=="mermaid" {let(svg,_,_)=crate::markdown::mermaid::diagram_svg(&text,true)?;payload["svg"]=svg.into();}
                    else if kind=="html" {let granted=payload["state"]["assetRoot"].as_str().map(PathBuf::from);payload["html"]=documents::workspace_html(&text,&path,granted.as_deref().or(path.parent()).unwrap_or(std::path::Path::new("/"))).into();}
                    let readonly=bytes.len()>document::MAX_TEXT_BYTES;
                    payload["readonly"]=readonly.into();payload["text"]=text.clone().into();
                    if !readonly {let bom=bytes.starts_with(b"\xef\xbb\xbf");let raw=text.strip_prefix('\u{feff}').unwrap_or(&text);let table=matches!(kind,"csv"|"tsv");let crlf=!table&&raw.contains("\r\n");let text=TextDocument{text:if table{raw.to_owned()}else{raw.replace("\r\n","\n").replace('\r',"\n")},crlf,cr:!table&&!crlf&&raw.contains('\r'),bom,disk:bytes};payload["text"]=text.text.clone().into();doc=Some(text);}
                }
            }
            Ok::<_,String>(Some((payload,doc,stamp)))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(Some((payload, doc, stamp))) => {
                        this.document = doc;
                        this.autosave = None;
                        this.studio.loaded_text = this
                            .document
                            .as_ref()
                            .map(|doc| doc.text.clone())
                            .unwrap_or_else(|| payload["text"].as_str().unwrap_or_default().into());
                        if let Some(doc) = &this.document {
                            this.input.update(cx, |input, cx| {
                                input.reload_file(doc.text.clone(), false, cx)
                            });
                        }
                        this.preview = true;
                        this.error = None;
                        this.dirty = false;
                        this.disk_changed = false;
                        this.studio.binary_stamp = Some(stamp);
                        this.install_studio(payload, cx);
                        cx.emit(FileEvent::Dirty);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        this.error = Some(e);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        true
    }
    pub(super) fn begin_text_reload(&mut self, text: &str, force: bool, cx: &mut Context<Self>) {
        if self.studio.surface.is_some() && (force || self.studio.loaded_text != text) {
            self.hide_studio(cx);
            self.studio.subscription = None;
            self.studio.surface = None;
        }
    }
    pub(super) fn prepare_text_studio(&mut self, cx: &mut Context<Self>) {
        let text = self.input.read(cx).content.to_string();
        if let Some(kind) = kind(&self.path) {
            if self.document.is_none()
                || (self.studio.surface.is_some() && self.studio.loaded_text == text)
            {
                return;
            }
            self.hide_studio(cx);
            self.studio.subscription = None;
            self.studio.surface = None;
            let path = PathBuf::from(&self.path);
            let state = self.studio.preferences.clone();
            let source = text.clone();
            let work=cx.background_executor().spawn(async move{let mut p=json!({"kind":kind,"path":path.to_string_lossy(),"state":state,"text":source,"python":documents::python().map(|p|p.to_string_lossy().into_owned())});if kind=="ipynb"{documents::notebook(&source)?;}else if kind=="mermaid"{p["svg"]=crate::markdown::mermaid::diagram_svg(&source,true)?.0.into();}else if kind=="html"{let granted=p["state"]["assetRoot"].as_str().map(PathBuf::from);p["html"]=documents::workspace_html(&source,&path,granted.as_deref().or(path.parent()).ok_or("File has no parent")?).into();}Ok::<_,String>(p)});
            cx.spawn(async move |this, cx| {
                let result = work.await;
                let _ = this.update(cx, |this, cx| {
                    if this.input.read(cx).content.as_ref() != text {
                        return;
                    }
                    match result {
                        Ok(p) => this.install_studio(p, cx),
                        Err(e) => {
                            this.preview = false;
                            this.error = Some(e);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let conflicts: Vec<Value> = documents::conflicts(&text)
            .unwrap_or_default()
            .into_iter()
            .map(|c| {
                let start = text[..c.start].encode_utf16().count();
                let end = text[..c.end].encode_utf16().count();
                let mut v = serde_json::to_value(c).unwrap_or_default();
                v["start"] = start.into();
                v["end"] = end.into();
                v
            })
            .collect();
        if !self.is_markdown() && conflicts.is_empty() {
            if self.studio.kind.as_deref() == Some("text") {
                self.hide_studio(cx);
                self.studio.subscription = None;
                self.studio.surface = None;
                self.studio.kind = None;
                if !self.is_svg() {
                    self.preview = false;
                }
            }
            return;
        }
        if self.studio.surface.is_some() && self.studio.loaded_text == text {
            return;
        }
        self.hide_studio(cx);
        self.studio.subscription = None;
        self.studio.surface = None;
        let path = PathBuf::from(&self.path);
        let root = state_root();
        let kind = if self.is_markdown() {
            "markdown"
        } else {
            "merge"
        };
        let work=cx.background_executor().spawn(async move {let state=documents::state(&root,&path).unwrap_or_else(|_|json!({}));let assets=documents::markdown_assets(&text,&path,path.parent().unwrap_or(std::path::Path::new("/")));let mut wiki=Vec::new();if let Some(parent)=path.parent()&& let Ok(entries)=std::fs::read_dir(parent){for e in entries.flatten().take(1000){if e.path().extension().is_some_and(|x|x=="md"){wiki.push(e.file_name().to_string_lossy().into_owned());}}}json!({"kind":kind,"path":path.to_string_lossy(),"text":text,"conflicts":conflicts,"state":state,"wiki":wiki,"assets":assets})});
        cx.spawn(async move |this, cx| {
            let payload = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.input.read(cx).content.as_ref()
                    != payload["text"].as_str().unwrap_or_default()
                {
                    return;
                }
                if kind == "merge" {
                    this.preview = true;
                }
                this.install_studio(payload, cx);
                cx.notify();
            });
        })
        .detach();
    }
    fn install_studio(&mut self, payload: Value, cx: &mut Context<Self>) {
        self.hide_studio(cx);
        self.studio.loaded_text = payload["text"].as_str().unwrap_or_default().into();
        self.studio.preferences = payload["state"]
            .as_object()
            .map(|state| Value::Object(state.clone()))
            .unwrap_or_else(|| json!({}));
        self.studio.kind = payload["kind"].as_str().map(str::to_owned);
        let surface = cx.new(|_| DocumentSurface::new(markup(&payload)));
        self.studio.subscription = Some(cx.subscribe(&surface, |this, _, event: &Message, cx| {
            this.studio_message(&event.0, cx)
        }));
        self.studio.surface = Some(surface);
    }
    fn studio_reply(&self, value: Value, cx: &App) {
        if let Some(s) = &self.studio.surface {
            s.read(cx).send(&value);
        }
    }
    fn studio_message(&mut self, value: &Value, cx: &mut Context<Self>) {
        let event = value["type"].as_str().unwrap_or_default();
        match event {
            "changed" | "save" => {
                // A hidden engine may finish a pending callback after Source
                // took ownership of the draft. It must not replace that text.
                if !self.preview {
                    return;
                }
                let Some(text) = value["text"].as_str() else {
                    return;
                };
                if text.len() > document::MAX_TEXT_BYTES || self.document.is_none() {
                    self.studio_reply(json!({"type":"message","error":true,"message":"This preview is read only or exceeds the editable size limit."}),cx);
                    return;
                }
                self.studio.loaded_text = text.into();
                let text = text.to_owned();
                self.input.update(cx, |input, cx| {
                    if input.content.as_ref() != text {
                        input.reload_file(text, false, cx);
                    }
                });
                self.edited(cx);
                if event == "save" {
                    self.save(cx);
                }
            }
            "state" => {
                let path = PathBuf::from(&self.path);
                let root = state_root();
                let state = value["state"].clone();
                if !state.is_object() || state.to_string().len() > 128 * 1024 {
                    return;
                }
                self.studio.preferences = state.clone();
                cx.background_executor()
                    .spawn(async move {
                        let _ = documents::save_state(&root, &path, &state);
                    })
                    .detach();
            }
            "annotate" => {
                // Editor "Add note" → shared core notes store, so the
                // Annotate view and send-to-agent see the same notes.
                let quote = value["quote"].as_str().unwrap_or_default().to_string();
                let comment = value["comment"].as_str().unwrap_or_default().to_string();
                if quote.trim().is_empty() || comment.trim().is_empty() {
                    return;
                }
                let path = PathBuf::from(&self.path);
                let root = PathBuf::from(&self.cwd);
                let rel = path
                    .strip_prefix(&root)
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| {
                        path.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    });
                let text = if self.studio.loaded_text.is_empty() {
                    std::fs::read_to_string(&path).unwrap_or_default()
                } else {
                    self.studio.loaded_text.clone()
                };
                cx.background_executor()
                    .spawn(async move {
                        let blocks = monocode_core::markup::split_blocks(&text);
                        let needle = monocode_core::markup::normalize_block_text(&quote);
                        if let Some(block) = blocks.iter().find(|block| {
                            !needle.is_empty()
                                && monocode_core::markup::normalize_block_text(&block.text)
                                    .contains(&needle)
                        }) {
                            let _ = monocode_core::markup::add_note_for_block(
                                &root, &rel, block, &comment,
                            );
                        }
                    })
                    .detach();
            }
            "copy-file" => {
                cx.write_to_clipboard(gpui::ClipboardItem {
                    entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
                        vec![PathBuf::from(&self.path)].into(),
                    ))],
                });
            }
            "kernel" => self.studio_kernel(value, cx),
            "compare-image" | "grant-folder" => {
                let folder = event == "grant-folder";
                let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: !folder,
                    directories: folder,
                    multiple: false,
                    prompt: Some(
                        if folder {
                            "Grant local preview assets"
                        } else {
                            "Compare with image"
                        }
                        .into(),
                    ),
                });
                cx.spawn(async move|this,cx|{let Ok(Ok(Some(paths)))=picker.await else{return;};let Some(chosen)=paths.into_iter().next()else{return;};let Ok((path,text))=this.update(cx,|this,cx|(PathBuf::from(&this.path),this.current_source(cx)))else{return;};let work=cx.background_executor().spawn(async move{if folder{Ok(json!({"type":"html","html":documents::workspace_html(&text,&path,&chosen),"root":chosen.to_string_lossy()}))}else{let before=documents::scoped_asset(&path,path.parent().ok_or("Image has no parent")?)?;let after=documents::scoped_asset(&chosen,chosen.parent().ok_or("Image has no parent")?)?;Ok::<_,String>(json!({"type":"image-comparison","before":before,"after":after}))}});let result=work.await;let _=this.update(cx,|this,cx|this.studio_reply(result.unwrap_or_else(|e|json!({"type":"message","error":true,"message":e})),cx));}).detach();
            }
            "neovim" => {
                if self.dirty {
                    self.error =
                        Some("Save or discard the editor draft before opening Neovim.".into());
                    return;
                }
                let Some(nvim) = monocode_core::scm::resolve_gui_binary("nvim") else {
                    self.error = Some("Neovim was not found on your terminal PATH.".into());
                    return;
                };
                self.hide_studio(cx);
                let terminal = cx.new(|cx| crate::terminal::Terminal::new(self.cwd.clone(), cx));
                let cmd = format!(
                    "{} -- {}",
                    shell_quote(&nvim.to_string_lossy()),
                    shell_quote(&self.path)
                );
                terminal.update(cx, |t, cx| t.run(&cmd, cx));
                self.studio.neovim = Some(terminal);
                self.dirty = true;
                cx.emit(FileEvent::Dirty);
                cx.notify();
            }
            "open" => {
                if let Some(path) = value["path"].as_str() {
                    let lower = path.to_ascii_lowercase();
                    if lower.starts_with("https://")
                        || lower.starts_with("http://")
                        || lower.starts_with("mailto:")
                    {
                        let external = value["external"].as_bool().unwrap_or(false);
                        crate::web_links::request_active(path, external, cx);
                    } else if !path.contains("://")
                        && !path.starts_with("javascript:")
                        && !path.starts_with("data:")
                    {
                        let base = PathBuf::from(&self.path)
                            .parent()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_else(|| self.cwd.clone());
                        let (resolved, _) = super::file_location(path, &base);
                        cx.dispatch_action(&OpenPath(resolved));
                    }
                }
            }
            "compare" | "publish" | "revoke" => {
                let path = PathBuf::from(&self.path);
                let cwd = PathBuf::from(&self.cwd);
                let v = value.clone();
                let work=cx.background_executor().spawn(async move{match v["type"].as_str(){Some("compare")=>documents::compare(&cwd,&path,v["from"].as_str().unwrap_or_default(),v["to"].as_str().unwrap_or_default()),Some("publish")=>documents::publish(path.file_name().and_then(|n|n.to_str()).unwrap_or("artifact.txt"),v["text"].as_str().unwrap_or_default()).map(|url|json!({"type":"published","url":url})),Some("revoke")=>documents::revoke(v["url"].as_str().unwrap_or_default()).map(|_|json!({"type":"message","message":"Published artifact revoked"})),_=>Err("Unsupported operation".into())}});
                cx.spawn(async move |this, cx| {
                    let r = work.await;
                    let _ = this.update(cx, |this, cx| {
                        this.studio_reply(
                            r.unwrap_or_else(
                                |e| json!({"type":"message","error":true,"message":e}),
                            ),
                            cx,
                        )
                    });
                })
                .detach();
            }
            _ => {}
        }
    }
    fn studio_kernel(&mut self, value: &Value, cx: &mut Context<Self>) {
        if self.document.is_none() {
            self.studio_reply(json!({"type":"message","error":true,"message":"This notebook preview is read only."}),cx);
            return;
        }
        let command = value["command"].as_str().unwrap_or_default();
        if !matches!(command, "execute" | "interrupt" | "restart") {
            return;
        }
        if command == "restart" {
            self.studio.kernel_events = None;
            self.studio.kernel_environment = None;
            if let Some(kernel) = self.studio.kernel.take() {
                cx.background_executor()
                    .spawn(async move { drop(kernel) })
                    .detach();
            }
            self.studio_reply(json!({"type":"message","message":"Kernel stopped. Run a cell to start the selected environment."}),cx);
            self.studio_reply(json!({"type":"kernel","value":{"type":"stopped"}}), cx);
            return;
        }
        let selected = (
            value["python"].as_str().unwrap_or("python3").to_owned(),
            value["kernel"].as_str().unwrap_or("python3").to_owned(),
        );
        if command == "execute"
            && self
                .studio
                .kernel_environment
                .as_ref()
                .is_some_and(|active| active != &selected)
        {
            self.studio_reply(json!({"type":"message","error":true,"message":"Restart the kernel before changing Python or the selected environment."}),cx);
            return;
        }
        if self.studio.kernel.is_none() {
            if command != "execute" {
                return;
            }
            let python = PathBuf::from(value["python"].as_str().unwrap_or("python3"));
            let kernel = value["kernel"].as_str().unwrap_or("python3");
            let cwd = PathBuf::from(&self.cwd);
            match documents::Kernel::start(&cwd, &python, kernel) {
                Ok(kernel) => {
                    self.studio.kernel_environment = Some(selected);
                    let rx = kernel.output.clone();
                    self.studio.kernel = Some(kernel);
                    self.studio.kernel_events = Some(cx.spawn(async move |this, cx| {
                        while let Ok(value) = rx.recv().await {
                            if this
                                .update(cx, |this, cx| {
                                    this.studio_reply(json!({"type":"kernel","value":value}), cx)
                                })
                                .is_err()
                            {
                                break;
                            }
                        }
                    }));
                }
                Err(e) => {
                    self.studio_reply(json!({"type":"message","error":true,"message":e}), cx);
                    return;
                }
            }
        }
        if let Some(kernel) = &self.studio.kernel
            && let Err(e) = kernel.send(value)
        {
            self.studio_reply(json!({"type":"message","error":true,"message":e}), cx);
        }
    }
    pub(super) fn studio_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .gap_1()
            .child(
                div()
                    .id("file-more-tools")
                    .role(Role::Button)
                    .aria_label("Document tools")
                    .cursor_pointer()
                    .px_2()
                    .rounded_md()
                    .text_size(px(11.))
                    .hover(|d| d.bg(content(0.1)))
                    .child(if self.studio.neovim.is_some() {
                        "Close Neovim"
                    } else {
                        "Tools"
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        if this.studio.neovim.is_some() {
                            let answer=window.prompt(PromptLevel::Warning,"Close Neovim?",Some("Save buffers with :write before closing. Unsaved Neovim buffers will be discarded."),&["Close Neovim","Cancel"],cx);
                            cx.spawn_in(window,async move|this,cx|{if matches!(answer.await,Ok(0)){let _=this.update(cx,|this,cx|{this.studio.neovim=None;this.load(true,cx);cx.notify();});}}).detach();
                        } else if this.studio.surface.is_none() {
                            this.open_document_tools(cx);
                        } else {
                            this.toggle_preview(window,cx);
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }
    fn open_document_tools(&mut self, cx: &mut Context<Self>) {
        let mut payload = json!({"kind":"text","path":self.path,"text":self.input.read(cx).content.to_string(),"state":{}});
        if self.image.is_none() {
            self.install_studio(payload, cx);
            self.preview = true;
            return;
        }
        let path = PathBuf::from(&self.path);
        let work = cx.background_executor().spawn(async move {
            let bytes = documents::read(&path)?;
            let mime = documents::image_mime(&path)
                .ok_or("Image format is not supported by the comparison tool")?;
            payload["kind"] = "image".into();
            payload["image"] = format!(
                "data:{mime};base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
            .into();
            Ok::<_, String>(payload)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(p) => {
                        this.install_studio(p, cx);
                        this.preview = true;
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn structured_drafts_preserve_encoding_and_reject_external_overwrites(cx: &mut TestAppContext) {
        let directory =
            std::env::temp_dir().join(format!("monocode-studio-save-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("data.csv");
        let original = "\u{feff}\"name\",value\r\none,first\nsecond,value\r";
        std::fs::write(&path, original).unwrap();
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                let git =
                    cx.new(|cx| ProjectGit::new(directory.to_string_lossy().into_owned(), cx));
                cx.new(|cx| FileEditor::new(path.to_string_lossy().into_owned(), git, cx))
            })
            .unwrap()
        });
        cx.run_until_parked();
        window
            .update(cx, |editor, _, cx| {
                assert!(editor.preview && editor.studio.available());
                assert!(!editor.dirty);
                editor.studio_message(
                    &json!({"type":"save","text":"\"name\",value\r\none,first\nsecond,value\r"}),
                    cx,
                );
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        window
            .update(cx, |editor, _, cx| {
                editor.studio_message(
                    &json!({"type":"changed","text":"\"name\",value\r\none,edited\nsecond,value\r"}),
                    cx,
                );
                assert!(editor.dirty);
            })
            .unwrap();
        std::fs::write(&path, "external\n").unwrap();
        window.update(cx, |editor, _, cx| editor.save(cx)).unwrap();
        cx.run_until_parked();
        window
            .update(cx, |editor, _, cx| {
                assert!(editor.dirty);
                assert_eq!(
                    editor.current_source(cx),
                    "\"name\",value\r\none,edited\nsecond,value\r"
                );
                assert!(editor.error.as_ref().unwrap().contains("changed on disk"));
            })
            .unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "external\n");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[gpui::test]
    fn source_owns_the_draft_after_leaving_preview(cx: &mut TestAppContext) {
        let directory =
            std::env::temp_dir().join(format!("monocode-studio-switch-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("data.csv");
        std::fs::write(&path, "name,value\none,first\n").unwrap();
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                let git =
                    cx.new(|cx| ProjectGit::new(directory.to_string_lossy().into_owned(), cx));
                cx.new(|cx| FileEditor::new(path.to_string_lossy().into_owned(), git, cx))
            })
            .unwrap()
        });
        cx.run_until_parked();
        window
            .update(cx, |editor, window, cx| {
                editor.toggle_preview(window, cx);
                assert!(!editor.preview);
                editor.input.update(cx, |input, cx| {
                    input.reload_file("name,value\none,source\n".into(), false, cx)
                });
                editor.edited(cx);
                editor.studio_message(&json!({"type":"changed","text":"stale,callback\n"}), cx);
                assert_eq!(editor.current_source(cx), "name,value\none,source\n");
                editor.toggle_preview(window, cx);
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |editor, _, cx| {
                assert!(editor.preview && editor.studio.available());
                assert_eq!(editor.current_source(cx), "name,value\none,source\n");
                assert!(editor.dirty);
            })
            .unwrap();
        let _ = std::fs::remove_dir_all(directory);
    }

    #[gpui::test]
    fn disk_reloads_in_preview_keep_documents_clean_without_autosave(cx: &mut TestAppContext) {
        let directory =
            std::env::temp_dir().join(format!("monocode-studio-reload-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let md_path = directory.join("notes.md");
        std::fs::write(&md_path, "# Plan\n\n- first\n").unwrap();
        let csv_path = directory.join("data.csv");
        std::fs::write(&csv_path, "name,value\none,first\n").unwrap();
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));

        let md_window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                let git =
                    cx.new(|cx| ProjectGit::new(directory.to_string_lossy().into_owned(), cx));
                cx.new(|cx| FileEditor::new(md_path.to_string_lossy().into_owned(), git, cx))
            })
            .unwrap()
        });
        cx.run_until_parked();
        md_window
            .update(cx, |editor, _, cx| {
                assert!(editor.preview && editor.studio.available());
                assert!(!editor.dirty);
                assert!(editor.autosave.is_none());
                assert_eq!(editor.current_source(cx), "# Plan\n\n- first\n");
            })
            .unwrap();

        std::fs::write(&md_path, "# Plan\n\n- first\n- second\n").unwrap();
        md_window
            .update(cx, |editor, _, cx| editor.load(false, cx))
            .unwrap();
        cx.run_until_parked();
        md_window
            .update(cx, |editor, _, cx| {
                assert!(editor.preview && editor.studio.available());
                assert!(!editor.dirty);
                assert!(editor.autosave.is_none());
                assert_eq!(editor.current_source(cx), "# Plan\n\n- first\n- second\n");
            })
            .unwrap();

        let csv_window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                let git =
                    cx.new(|cx| ProjectGit::new(directory.to_string_lossy().into_owned(), cx));
                cx.new(|cx| FileEditor::new(csv_path.to_string_lossy().into_owned(), git, cx))
            })
            .unwrap()
        });
        cx.run_until_parked();
        std::fs::write(&csv_path, "name,value\none,reloaded\n").unwrap();
        csv_window
            .update(cx, |editor, _, cx| editor.load_studio(false, cx))
            .unwrap();
        cx.run_until_parked();
        csv_window
            .update(cx, |editor, _, cx| {
                assert!(editor.preview && editor.studio.available());
                assert!(!editor.dirty);
                assert!(editor.autosave.is_none());
                assert_eq!(editor.current_source(cx), "name,value\none,reloaded\n");
            })
            .unwrap();

        let _ = std::fs::remove_dir_all(directory);
    }
}
