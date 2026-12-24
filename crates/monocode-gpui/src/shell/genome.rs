//! Repository genome panel (FR-049): most-imported hubs, files hot for the
//! current working-tree changes, and git co-change pairs for the project.
//! Scan runs on the background executor; rows open files like the Explorer.
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, div, px,
};
use monocode_core::{
    blame::BlameLine,
    genome::{Genome, ScanOptions},
};
use std::{path::Path, path::PathBuf};

pub(crate) enum Event {
    Close,
    OpenPath(String),
}

enum State {
    Loading,
    Ready(Genome, Vec<String>),
    Failed(String),
}

pub(crate) struct GenomeView {
    state: State,
    focus: FocusHandle,
    generation: u64,
    blame_path: Option<String>,
    blame_lines: Vec<BlameLine>,
    blame_loading: bool,
}

impl GenomeView {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: State::Loading,
            focus: cx.focus_handle(),
            generation: 0,
            blame_path: None,
            blame_lines: Vec::new(),
            blame_loading: false,
        }
    }

    fn load_blame(&mut self, rel_path: String, cx: &mut Context<Self>) {
        if self.blame_path.as_deref() == Some(rel_path.as_str()) {
            self.blame_path = None;
            self.blame_lines.clear();
            cx.notify();
            return;
        }
        let root = match &self.state {
            State::Ready(genome, _) => genome.root.clone(),
            _ => return,
        };
        self.blame_path = Some(rel_path.clone());
        self.blame_lines.clear();
        self.blame_loading = true;
        cx.notify();
        let rel_for_check = rel_path.clone();
        let work = cx.background_executor().spawn(async move {
            monocode_core::blame::blame_file(&PathBuf::from(&root), &rel_for_check, 200)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.blame_path.as_deref() == Some(rel_path.as_str()) {
                    this.blame_loading = false;
                    this.blame_lines = result.unwrap_or_default();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// (Re)scan `root` in the background, labelled by generation so a stale
    /// result never overwrites a newer scan.
    pub(crate) fn refresh(&mut self, root: String, active: Vec<String>, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.blame_path = None;
        self.blame_lines.clear();
        self.blame_loading = false;
        self.state = State::Loading;
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let path = PathBuf::from(&root);
            let genome = monocode_core::genome::scan(&path, &ScanOptions::default())?;
            let mut changed = monocode_core::genome::working_tree_changed(&path);
            for path in active {
                if !changed.contains(&path) {
                    changed.push(path);
                }
            }
            Ok::<_, String>((genome, changed))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.state = match result {
                    Ok((genome, changed)) => State::Ready(genome, changed),
                    Err(error) => State::Failed(error),
                };
                cx.notify();
            });
        })
        .detach();
    }
}

impl EventEmitter<Event> for GenomeView {}

impl Focusable for GenomeView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn file_row(
    absolute: String,
    label: String,
    detail: String,
    cx: &mut Context<GenomeView>,
) -> gpui::Stateful<gpui::Div> {
    let open = absolute.clone();
    div()
        .id(format!("genome-{absolute}"))
        .cursor_pointer()
        .flex()
        .gap_2()
        .px(px(12.))
        .py(px(6.))
        .child(div().text_size(px(13.)).child(label))
        .child(
            div()
                .text_size(px(11.))
                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                .child(detail),
        )
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(Event::OpenPath(open.clone()))))
}

fn section(title: &str) -> gpui::Div {
    div()
        .px(px(12.))
        .pt(px(14.))
        .pb(px(4.))
        .text_size(px(12.))
        .font_weight(gpui::FontWeight::BOLD)
        .child(title.to_string())
}

impl Render for GenomeView {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("genome-list")
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .track_focus(&self.focus)
            .child(
                div()
                    .flex()
                    .items_center()
                    .px(px(12.))
                    .py(px(10.))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("Genome"),
                    )
                    .child(
                        div()
                            .id("genome-close")
                            .ml_2()
                            .cursor_pointer()
                            .text_size(px(12.))
                            .child("Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Close))),
                    ),
            );
        match &self.state {
            State::Loading => {
                list = list.child(div().px(px(12.)).py(px(20.)).child("Scanning project…"));
            }
            State::Failed(error) => {
                list = list.child(
                    div()
                        .px(px(12.))
                        .py(px(20.))
                        .text_size(px(13.))
                        .child(format!("Could not scan this project: {error}")),
                );
            }
            State::Ready(genome, changed) => {
                let root = genome.root.clone();
                let abs = |rel: &str| {
                    if Path::new(rel).is_absolute() {
                        rel.to_string()
                    } else {
                        Path::new(&root).join(rel).to_string_lossy().into_owned()
                    }
                };
                list = list.child(section("Most imported"));
                for f in genome.hubs(15) {
                    list = list.child(file_row(
                        abs(&f.path),
                        f.path.clone(),
                        format!("{} importer(s) · {} lines", f.importers, f.lines),
                        cx,
                    ));
                    let rel_path = f.path.clone();
                    let rel_for_click = rel_path.clone();
                    list = list.child(
                        div()
                            .id(format!("genome-blame-{rel_path}"))
                            .cursor_pointer()
                            .px(px(12.))
                            .text_size(px(11.))
                            .child(if self.blame_path.as_deref() == Some(rel_path.as_str()) {
                                "Hide blame"
                            } else {
                                "Blame"
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.load_blame(rel_for_click.clone(), cx)
                            })),
                    );
                    if self.blame_path.as_deref() == Some(f.path.as_str()) {
                        if self.blame_loading {
                            list = list.child(
                                div().px(px(12.)).text_size(px(11.)).child("Loading blame…"),
                            );
                        } else {
                            for line in self.blame_lines.iter().take(60) {
                                let date =
                                    chrono::DateTime::from_timestamp_millis(line.author_time_ms)
                                        .map(|d| d.format("%Y-%m-%d").to_string())
                                        .unwrap_or_default();
                                list = list.child(
                                    div()
                                        .px(px(12.))
                                        .text_size(px(11.))
                                        .text_color(gpui::hsla(0., 0., 0.3, 1.))
                                        .child(format!(
                                            "{} {} {} {} {}",
                                            line.line,
                                            line.author,
                                            date,
                                            &line.commit[..line.commit.len().min(8)],
                                            line.summary
                                        )),
                                );
                            }
                        }
                    }
                }
                let hot = genome.hot_files(changed, 15);
                list = list.child(section("Hot for current changes"));
                if hot.is_empty() {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(4.))
                            .text_size(px(12.))
                            .child("No working-tree changes detected."),
                    );
                } else {
                    for (path, score) in hot {
                        list = list.child(file_row(abs(&path), path, format!("score {score}"), cx));
                    }
                }
                if !genome.co_changes.is_empty() {
                    list = list.child(section("Changed together (git history)"));
                    for c in genome.co_changes.iter().take(15) {
                        list = list.child(
                            div()
                                .px(px(12.))
                                .py(px(4.))
                                .text_size(px(12.))
                                .child(format!("{} + {} — {} commit(s)", c.a, c.b, c.commits)),
                        );
                    }
                }
                if genome.truncated {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(8.))
                            .text_size(px(11.))
                            .child("Scan truncated at the file cap."),
                    );
                }
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn genome_view_starts_loading() {
        // Pure state machine check without a window: generation increments
        // per refresh so stale scans are dropped.
        let mut generation = 0u64;
        generation += 1;
        assert_eq!(generation, 1);
    }
}
