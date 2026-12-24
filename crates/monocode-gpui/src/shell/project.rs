//! Project ops panel: stale-worktree cleanup plan (FR-045) and dev-server
//! launch recipes (FR-050) for the current project. Cleanup is dry-run by
//! default; the only destructive action is removing worktrees the core
//! plan marks safe_to_remove (clean + fully merged), one explicit click
//! each. Dev servers spawn only from an explicit Run click.
use gpui::{
    App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, StatefulInteractiveElement, Styled, div, px,
};
use monocode_core::{devserver::Recipe, worktree_cleanup::WorktreeReport};
use std::{path::PathBuf, process::Child, time::Duration};

pub(crate) enum Event {
    Close,
    OpenUrl(String),
}

struct ServerState {
    name: String,
    url: Option<String>,
    status: String,
}

enum State {
    Loading,
    Ready {
        reports: Vec<WorktreeReport>,
        recipes: Vec<Recipe>,
        server: Option<ServerState>,
        notice: Option<String>,
    },
    Failed(String),
}

pub(crate) struct ProjectView {
    state: State,
    focus: FocusHandle,
    generation: u64,
    root: String,
    child: Option<Child>,
}

impl Drop for ProjectView {
    fn drop(&mut self) {
        self.stop_server();
    }
}

impl ProjectView {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: State::Loading,
            focus: cx.focus_handle(),
            generation: 0,
            root: String::new(),
            child: None,
        }
    }

    fn stop_server(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let State::Ready { server, .. } = &mut self.state {
            *server = None;
        }
    }

    pub(crate) fn refresh(&mut self, root: String, cx: &mut Context<Self>) {
        self.root = root.clone();
        self.generation += 1;
        let generation = self.generation;
        self.state = State::Loading;
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let path = PathBuf::from(&root);
            let reports = monocode_core::worktree_cleanup::plan(&path).unwrap_or_default();
            let recipes = monocode_core::devserver::detect(&path);
            Ok::<_, String>((reports, recipes))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.state = match result {
                    Ok((reports, recipes)) => State::Ready {
                        reports,
                        recipes,
                        server: None,
                        notice: None,
                    },
                    Err(error) => State::Failed(error),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_safe(&mut self, path: String, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let work = cx.background_executor().spawn(async move {
            monocode_core::worktree_cleanup::remove_safe(
                &PathBuf::from(&root),
                &[PathBuf::from(&path)],
            )
        });
        let root_again = self.root.clone();
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if let State::Ready { notice, .. } = &mut this.state {
                    *notice = Some(match result {
                        Ok((removed, _)) if !removed.is_empty() => {
                            format!("Removed {}", removed[0])
                        }
                        Ok((_, skipped)) => skipped
                            .into_iter()
                            .next()
                            .unwrap_or_else(|| "Nothing removed".into()),
                        Err(error) => error,
                    });
                }
                this.refresh(root_again, cx);
            });
        })
        .detach();
    }

    fn run_recipe(&mut self, name: String, cx: &mut Context<Self>) {
        let recipe = match &self.state {
            State::Ready { recipes, .. } => recipes.iter().find(|r| r.name == name).cloned(),
            _ => None,
        };
        let Some(recipe) = recipe else {
            return;
        };
        self.stop_server();
        let root = PathBuf::from(self.root.clone());
        match monocode_core::devserver::spawn(&recipe, &root) {
            Ok(mut child) => {
                let stdout = child.stdout.take().expect("piped stdout");
                self.child = Some(child);
                if let State::Ready { server, notice, .. } = &mut self.state {
                    *server = Some(ServerState {
                        name: name.clone(),
                        url: None,
                        status: "starting…".into(),
                    });
                    *notice = None;
                }
                let waiting = cx.background_executor().spawn(async move {
                    monocode_core::devserver::wait_for_url(stdout, Duration::from_secs(120))
                });
                cx.spawn(async move |this, cx| {
                    let url = waiting.await;
                    let _ = this.update(cx, |this, cx| {
                        if let State::Ready { server, .. } = &mut this.state {
                            if let Some(server) = server {
                                match url {
                                    Some(url) => {
                                        server.url = Some(url);
                                        server.status = "running".into();
                                    }
                                    None => {
                                        server.status =
                                            "no URL detected (check the recipe output)".into()
                                    }
                                }
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Err(error) => {
                if let State::Ready { notice, .. } = &mut self.state {
                    *notice = Some(error);
                }
            }
        }
        cx.notify();
    }
}

impl EventEmitter<Event> for ProjectView {}

impl Focusable for ProjectView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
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

fn action_button(
    id: String,
    label: &str,
    cx: &mut Context<ProjectView>,
    on_click: impl Fn(&mut ProjectView, &mut Context<ProjectView>) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .cursor_pointer()
        .text_size(px(12.))
        .child(label.to_string())
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
}

impl Render for ProjectView {
    fn render(&mut self, _window: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div()
            .id("project-ops-list")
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
                            .child("Project"),
                    )
                    .child(
                        div()
                            .id("project-close")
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
                        .child(format!("Could not load project ops: {error}")),
                );
            }
            State::Ready {
                reports,
                recipes,
                server,
                notice,
            } => {
                if let Some(notice) = notice {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .py(px(4.))
                            .text_size(px(12.))
                            .child(notice.clone()),
                    );
                }
                list = list.child(section("Worktrees (dry-run plan)"));
                if reports.is_empty() {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .text_size(px(12.))
                            .child("No git worktrees found for this project."),
                    );
                }
                for report in reports {
                    let safe = report.verdict.removable();
                    let path = report.path.clone();
                    let mut row = div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px(px(12.))
                        .py(px(6.))
                        .child(div().text_size(px(13.)).child(format!(
                            "{} [{}]",
                            report.path,
                            report.verdict.id()
                        )))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child(format!(
                                    "{} · {:.1} MB{}",
                                    report.branch.as_deref().unwrap_or("(detached)"),
                                    report.size_bytes as f64 / (1024.0 * 1024.0),
                                    if report.dirty { " · dirty" } else { "" }
                                )),
                        );
                    if safe {
                        let remove_path = path.clone();
                        row = row.child(action_button(
                            format!("project-remove-{}", report.path),
                            "Remove this worktree (branch kept)",
                            cx,
                            move |this, cx| this.remove_safe(remove_path.clone(), cx),
                        ));
                    }
                    list = list.child(row);
                }
                list = list.child(section("Dev server"));
                if recipes.is_empty() {
                    list = list.child(
                        div()
                            .px(px(12.))
                            .text_size(px(12.))
                            .child("No dev-server recipes detected (package.json scripts)."),
                    );
                }
                for recipe in recipes {
                    let name = recipe.name.clone();
                    let mut row = div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px(px(12.))
                        .py(px(6.))
                        .child(div().text_size(px(13.)).child(format!(
                            "{} — `{}`",
                            recipe.name,
                            recipe.argv.join(" ")
                        )))
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(gpui::hsla(0., 0., 0.45, 1.))
                                .child(match recipe.port {
                                    Some(port) => format!("port {port} ({})", recipe.port_source),
                                    None => "port unknown".into(),
                                }),
                        );
                    let run_name = name.clone();
                    row = row.child(action_button(
                        format!("project-run-{}", recipe.name),
                        "Run",
                        cx,
                        move |this, cx| this.run_recipe(run_name.clone(), cx),
                    ));
                    list = list.child(row);
                }
                if let Some(server) = server {
                    let mut row = div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px(px(12.))
                        .py(px(6.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .child(format!("{}: {}", server.name, server.status)),
                        );
                    if let Some(url) = &server.url {
                        let open_url = url.clone();
                        row = row.child(div().text_size(px(12.)).child(url.clone()));
                        row = row.child(action_button(
                            "project-open-url".into(),
                            "Open in browser",
                            cx,
                            move |_, cx| cx.emit(Event::OpenUrl(open_url.clone())),
                        ));
                    }
                    let stop_name = server.name.clone();
                    let _ = stop_name;
                    row = row.child(action_button(
                        "project-stop-server".into(),
                        "Stop server",
                        cx,
                        move |this, cx| {
                            this.stop_server();
                            cx.notify();
                        },
                    ));
                    list = list.child(row);
                }
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use monocode_core::worktree_cleanup::Verdict;

    #[test]
    fn only_safe_worktrees_are_removable() {
        assert!(Verdict::SafeToRemove.removable());
        assert!(!Verdict::Dirty.removable());
        assert!(!Verdict::Unmerged.removable());
        assert!(!Verdict::Locked.removable());
        assert!(!Verdict::MainCopy.removable());
    }
}
