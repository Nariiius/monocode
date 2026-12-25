//! Annotate view: annotate ANY document in the project (not just plans)
//! with numbered notes anchored to block content (hash-anchored, so
//! edits elsewhere in the file don't orphan or misattach them), then
//! send the numbered payload to the active session's agent. Replaces
//! the old cramped Project-panel plan editor.
use super::*;
use gpui::EventEmitter;
use std::path::{Path, PathBuf};

pub(crate) enum Event {
    Close,
    SendToAgent(String),
}

struct DocFile {
    rel: String,
    notes: usize,
}

struct OwnedNote {
    id: String,
    block_index: Option<usize>,
    excerpt: String,
    text: String,
}

pub(crate) struct AnnotateView {
    root: PathBuf,
    files: Vec<DocFile>,
    current: Option<String>,
    blocks: Vec<monocode_core::markup::PlanBlock>,
    truncated: bool,
    notes: Vec<OwnedNote>,
    selected: Option<usize>,
    note_input: gpui::Entity<crate::input::Input>,
    error: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    files_scroll: ScrollHandle,
}

const MAX_FILE_BYTES: u64 = 1 << 20;
const MAX_RENDERED_BLOCKS: usize = 600;

/// Theme-chip button (MonoCode design system: hairline border, tone fill).
fn mini_button<F>(
    cx: &mut Context<AnnotateView>,
    id: String,
    label: impl Into<gpui::SharedString>,
    tone: crate::theme::Chip,
    on_click: F,
) -> gpui::AnyElement
where
    F: Fn(&mut AnnotateView, &mut Context<AnnotateView>) + 'static,
{
    crate::theme::chip_button(id, None, label, tone)
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .into_any_element()
}

fn collect_markdown_files(root: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(root.to_path_buf(), 4)];
    while let Some((dir, depth)) = stack.pop() {
        if depth == 0 || out.len() >= 200 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if path.is_dir() {
                if !name.starts_with('.')
                    && !matches!(name.as_ref(), "target" | "node_modules" | "dist" | "build")
                {
                    stack.push((path, depth - 1));
                }
            } else if matches!(name.rsplit('.').next(), Some("md" | "markdown" | "txt")) {
                out.push(path);
            }
        }
    }
    out.sort_by_key(|path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
    });
    out.reverse();
    out.truncate(200);
    out
}

impl AnnotateView {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            root: PathBuf::new(),
            files: Vec::new(),
            current: None,
            blocks: Vec::new(),
            truncated: false,
            notes: Vec::new(),
            selected: None,
            note_input: cx.new(|cx| {
                crate::input::Input::field(
                    "Annotation",
                    "Note for the selected block…",
                    gpui::hsla(0., 0., 0.4, 1.),
                    cx,
                )
            }),
            error: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            files_scroll: ScrollHandle::new(),
        }
    }

    pub(crate) fn set_project(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if root == self.root && !self.files.is_empty() {
            return;
        }
        self.root = root;
        self.reload_files();
        if self.current.is_none() {
            self.current = self
                .files
                .iter()
                .find(|file| file.notes > 0)
                .or_else(|| self.files.first())
                .map(|file| file.rel.clone());
        }
        self.load_current();
        cx.notify();
    }

    fn reload_files(&mut self) {
        let all_notes = monocode_core::markup::load_notes(&self.root);
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for note in &all_notes {
            *counts.entry(note.file.clone()).or_default() += 1;
        }
        self.files = collect_markdown_files(&self.root)
            .into_iter()
            .filter_map(|path| {
                let rel = path.strip_prefix(&self.root).ok()?.display().to_string();
                let notes = counts.get(&rel).copied().unwrap_or(0);
                Some(DocFile { rel, notes })
            })
            .collect();
    }

    fn load_current(&mut self) {
        self.blocks.clear();
        self.notes.clear();
        self.selected = None;
        self.error = None;
        self.truncated = false;
        let Some(rel) = self.current.clone() else {
            return;
        };
        let path = self.root.join(&rel);
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > MAX_FILE_BYTES => {
                self.error = Some(format!(
                    "{rel} is {} KiB — annotation is capped at 1 MiB. Open it in the editor instead.",
                    meta.len() / 1024
                ));
                return;
            }
            Ok(_) => {}
            Err(error) => {
                self.error = Some(format!("{rel}: {error}"));
                return;
            }
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                self.error = Some(format!("{rel}: {error}"));
                return;
            }
        };
        let (blocks, truncated) =
            monocode_core::markup::split_blocks_capped(&text, monocode_core::markup::MAX_BLOCKS);
        self.blocks = blocks;
        self.truncated = truncated;
        self.refresh_notes();
    }

    fn refresh_notes(&mut self) {
        let Some(rel) = self.current.clone() else {
            self.notes.clear();
            return;
        };
        let all = monocode_core::markup::load_notes(&self.root);
        let mut resolved = monocode_core::markup::resolve_notes(&rel, &all, &self.blocks);
        resolved.sort_by(|a, b| {
            a.block_index
                .unwrap_or(usize::MAX)
                .cmp(&b.block_index.unwrap_or(usize::MAX))
                .then(a.note.created_at.cmp(&b.note.created_at))
        });
        self.notes = resolved
            .into_iter()
            .map(|resolved| OwnedNote {
                id: resolved.note.id.clone(),
                block_index: resolved.block_index,
                excerpt: resolved.note.excerpt.clone(),
                text: resolved.note.note.clone(),
            })
            .collect();
    }

    fn notes_on_block(&self, block_index: usize) -> usize {
        self.notes
            .iter()
            .filter(|note| note.block_index == Some(block_index))
            .count()
    }

    fn add_note(&mut self, cx: &mut Context<Self>) {
        let (Some(rel), Some(selected)) = (self.current.clone(), self.selected) else {
            self.error = Some("Select a block first, then write its note.".into());
            cx.notify();
            return;
        };
        let Some(block) = self.blocks.get(selected).cloned() else {
            return;
        };
        let text = self.note_input.read(cx).content.trim().to_string();
        if text.is_empty() {
            self.error = Some("Write the note first.".into());
            cx.notify();
            return;
        }
        match monocode_core::markup::add_note_for_block(&self.root, &rel, &block, &text) {
            Ok(_) => {
                self.error = None;
                self.note_input
                    .update(cx, |input, cx| input.set_text(String::new(), cx));
                self.reload_files();
                self.refresh_notes();
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn remove_note(&mut self, id: String, cx: &mut Context<Self>) {
        let _ = monocode_core::markup::remove_note(&self.root, &id);
        self.reload_files();
        self.refresh_notes();
        cx.notify();
    }

    fn send_to_agent(&mut self, cx: &mut Context<Self>) {
        let Some(rel) = self.current.clone() else {
            return;
        };
        if self.notes.is_empty() {
            self.error = Some("No annotations yet — add at least one note first.".into());
            cx.notify();
            return;
        }
        let all = monocode_core::markup::load_notes(&self.root);
        let payload = monocode_core::markup::plan_notes_text(&rel, &all, &self.blocks);
        cx.emit(Event::SendToAgent(payload));
    }
}

impl EventEmitter<Event> for AnnotateView {}
impl Focusable for AnnotateView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for AnnotateView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut ui = div()
            .id("annotate-view")
            .key_context("Annotate")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background_base())
            .text_color(content(0.85));
        let header_label = self
            .current
            .clone()
            .unwrap_or_else(|| "no document open".to_string());
        ui = ui.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .px(px(12.))
                .py(px(10.))
                .border_b_1()
                .border_color(content(0.08))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("Annotate"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(content(0.5))
                        .child(header_label),
                )
                .child(mini_button(
                    cx,
                    "annotate-send".to_string(),
                    "Send annotations to agent".to_string(),
                    crate::theme::Chip::Primary,
                    |this, cx| this.send_to_agent(cx),
                ))
                .child(div().w(px(4.)))
                .child(mini_button(
                    cx,
                    "annotate-close".to_string(),
                    "Close".to_string(),
                    crate::theme::Chip::Quiet,
                    |_this, cx| cx.emit(Event::Close),
                )),
        );
        if let Some(error) = &self.error {
            ui = ui.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(gpui::hsla(0.0, 0.65, 0.6, 1.))
                    .child(error.clone()),
            );
        }
        let mut body = div().flex_1().min_h_0().flex();
        // File list
        let mut files_col = div()
            .w(px(220.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(content(0.08));
        let mut files_scroll = div()
            .id("annotate-files-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.files_scroll)
            .flex()
            .flex_col()
            .gap_1()
            .p_2();
        if self.files.is_empty() {
            files_scroll = files_scroll.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child("No Markdown or text files found in this project."),
            );
        }
        for file in &self.files {
            let rel = file.rel.clone();
            let active = self.current.as_deref() == Some(rel.as_str());
            files_scroll = files_scroll.child(
                div()
                    .id(format!("annotate-file-{rel}"))
                    .role(Role::Button)
                    .aria_label(rel.clone())
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(6.))
                    .py(px(3.))
                    .rounded_md()
                    .cursor_pointer()
                    .when(active, |div| div.bg(content(0.1)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .child(rel.clone()),
                    )
                    .when(file.notes > 0, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.6))
                                .child(format!("{}", file.notes)),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.current = Some(rel.clone());
                        this.load_current();
                        cx.notify();
                    })),
            );
        }
        files_col = files_col.child(files_scroll);
        body = body.child(files_col);
        // Document + notes column
        let mut main = div().flex_1().min_w_0().flex().flex_col();
        let mut blocks_col = div()
            .id("annotate-blocks-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap_1()
            .p_3();
        if self.current.is_none() {
            blocks_col = blocks_col.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child("Pick a document on the left to annotate it."),
            );
        }
        if self.truncated {
            blocks_col = blocks_col.child(div().text_size(px(12.)).text_color(content(0.5)).child(
                format!(
                    "Showing first {} blocks (document truncated).",
                    monocode_core::markup::MAX_BLOCKS
                ),
            ));
        }
        for (ix, block) in self.blocks.iter().take(MAX_RENDERED_BLOCKS).enumerate() {
            let selected = self.selected == Some(ix);
            let count = self.notes_on_block(ix);
            blocks_col = blocks_col.child(
                div()
                    .id(format!("annotate-block-{ix}"))
                    .role(Role::Button)
                    .aria_label(format!("Block {}", ix + 1))
                    .flex()
                    .items_start()
                    .gap_2()
                    .p_2()
                    .rounded_md()
                    .cursor_pointer()
                    .border_1()
                    .border_color(content(0.06))
                    .when(selected, |div| div.bg(content(0.1)))
                    .child(
                        div()
                            .w(px(34.))
                            .flex_shrink_0()
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child(format!("{}", ix + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .child(block.text.clone()),
                    )
                    .when(count > 0, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded_md()
                                .bg(content(0.14))
                                .text_size(px(11.))
                                .child(format!("{count}")),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(ix);
                        cx.notify();
                    })),
            );
        }
        if self.blocks.len() > MAX_RENDERED_BLOCKS {
            blocks_col = blocks_col.child(div().text_size(px(12.)).text_color(content(0.5)).child(
                format!(
                    "…and {} more blocks (rendering capped for smoothness).",
                    self.blocks.len() - MAX_RENDERED_BLOCKS
                ),
            ));
        }
        main = main.child(blocks_col);
        // Annotations list
        if !self.notes.is_empty() {
            let mut notes_col = div()
                .flex()
                .flex_col()
                .gap_1()
                .px(px(12.))
                .py(px(6.))
                .border_t_1()
                .border_color(content(0.08));
            notes_col = notes_col.child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(content(0.6))
                    .child(format!("Annotations ({})", self.notes.len())),
            );
            for (ix, note) in self.notes.iter().enumerate() {
                let label = match note.block_index {
                    Some(block) => format!("[block {}]", block + 1),
                    None => "[detached — block changed]".to_string(),
                };
                let note_id = note.id.clone();
                let jump = note.block_index;
                notes_col = notes_col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .child(format!(
                                    "{}. {label} \"{}\": {}",
                                    ix + 1,
                                    monocode_core::response::limit(&note.excerpt, 80),
                                    note.text
                                )),
                        )
                        .when(jump.is_some(), |div| {
                            div.child(mini_button(
                                cx,
                                format!("annotate-jump-{ix}"),
                                "Go".to_string(),
                                crate::theme::Chip::Quiet,
                                move |this, cx| {
                                    this.selected = jump;
                                    cx.notify();
                                },
                            ))
                        })
                        .child(mini_button(
                            cx,
                            format!("annotate-remove-{}", note.id),
                            "Remove".to_string(),
                            crate::theme::Chip::Danger,
                            move |this, cx| this.remove_note(note_id.clone(), cx),
                        )),
                );
            }
            main = main.child(notes_col);
        }
        // Composer
        let mut composer = div()
            .flex()
            .items_center()
            .gap_2()
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(content(0.08));
        composer = composer.child(div().flex_1().child(self.note_input.clone()));
        composer = composer.child(mini_button(
            cx,
            "annotate-add-note".to_string(),
            "Add note".to_string(),
            crate::theme::Chip::Primary,
            |this, cx| this.add_note(cx),
        ));
        main = main.child(composer);
        body = body.child(main);
        ui.child(body).into_any_element()
    }
}
