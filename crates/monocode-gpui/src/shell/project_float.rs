//! Project floating window: one project's tasks (beads, TODO cards,
//! Captain-plan tasks) in a floating panel. Select a task, then either
//! delegate it to a fresh worker (own worktree workspace) or assign it
//! to a session. Per-project: everything here is scoped to one cwd.
use super::*;
use gpui::EventEmitter;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) enum TaskRef {
    Bead { id: String },
    Todo { lane: usize, line: usize },
    Plan { plan_id: String, task_id: String },
}

#[derive(Clone)]
pub(crate) struct FloatTask {
    pub task_ref: TaskRef,
    pub title: String,
    pub meta: String,
    /// 0 in progress · 1 open · 2 blocked
    pub group: u8,
    pub brief: String,
}

pub(crate) enum Event {
    Close,
    Delegate(FloatTask),
    Assign { session_id: i64, task: FloatTask },
    MarkDone(FloatTask),
}

pub(crate) struct ProjectFloat {
    project: PathBuf,
    plans_root: PathBuf,
    tasks: Vec<FloatTask>,
    sessions: Vec<(i64, String)>,
    selected: Option<usize>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

fn group_name(group: u8) -> &'static str {
    match group {
        0 => "In progress",
        2 => "Blocked",
        _ => "Open",
    }
}

fn load_tasks(project: &Path, plans_root: &Path) -> Vec<FloatTask> {
    let mut tasks: Vec<FloatTask> = Vec::new();
    for bead in monocode_core::beads::list(project) {
        let group = match bead.status {
            monocode_core::beads::BeadStatus::InProgress => 0,
            monocode_core::beads::BeadStatus::Blocked => 2,
            monocode_core::beads::BeadStatus::Done => continue,
            monocode_core::beads::BeadStatus::Open => 1,
        };
        let mut brief = bead.title.clone();
        if !bead.body.trim().is_empty() {
            brief.push_str(&format!(
                "\n\n{}",
                monocode_core::response::limit(bead.body.trim(), 800)
            ));
        }
        tasks.push(FloatTask {
            task_ref: TaskRef::Bead {
                id: bead.id.clone(),
            },
            title: bead.title.clone(),
            meta: format!("bead {} · P{}", bead.id, bead.priority),
            group,
            brief,
        });
    }
    let board = monocode_core::todo_board::load(project);
    let done_lane = board.done_lane();
    for (lane_ix, lane) in board.lanes.iter().enumerate() {
        if Some(lane_ix) == done_lane {
            continue;
        }
        let title_lower = lane.title.to_lowercase();
        let group = if title_lower.contains("block") {
            2
        } else if title_lower.contains("progress")
            || title_lower.contains("doing")
            || title_lower.contains("active")
            || title_lower.contains("wip")
        {
            0
        } else {
            1
        };
        for card in &lane.cards {
            if card.done {
                continue;
            }
            tasks.push(FloatTask {
                task_ref: TaskRef::Todo {
                    lane: lane_ix,
                    line: card.line,
                },
                title: card.text.clone(),
                meta: format!("todo · {}", lane.title),
                group,
                brief: card.text.clone(),
            });
        }
    }
    let project_str = project.display().to_string();
    for plan in monocode_core::orchestrate::load_plans(plans_root) {
        if plan.cwd != project_str {
            continue;
        }
        for task in &plan.tasks {
            let group = match task.status {
                monocode_core::orchestrate::TaskStatus::Running => 0,
                monocode_core::orchestrate::TaskStatus::Pending => 1,
                _ => continue,
            };
            tasks.push(FloatTask {
                task_ref: TaskRef::Plan {
                    plan_id: plan.id.clone(),
                    task_id: task.id.clone(),
                },
                title: task.title.clone(),
                meta: format!("plan · {}", plan.title),
                group,
                brief: format!("{}\n\nGoal: {}", task.title, plan.goal),
            });
        }
    }
    tasks.sort_by_key(|task| task.group);
    tasks
}

fn mini_button<F>(
    cx: &mut Context<ProjectFloat>,
    id: String,
    label: String,
    on_click: F,
) -> gpui::AnyElement
where
    F: Fn(&mut ProjectFloat, &mut Context<ProjectFloat>) + 'static,
{
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .px(px(8.))
        .h(px(24.))
        .flex()
        .items_center()
        .rounded_md()
        .cursor_pointer()
        .bg(content(0.1))
        .text_size(px(12.))
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .into_any_element()
}

impl ProjectFloat {
    pub(crate) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            project: PathBuf::new(),
            plans_root: PathBuf::new(),
            tasks: Vec::new(),
            sessions: Vec::new(),
            selected: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }

    pub(crate) fn set_project(
        &mut self,
        project: PathBuf,
        plans_root: PathBuf,
        sessions: Vec<(i64, String)>,
        cx: &mut Context<Self>,
    ) {
        self.project = project;
        self.plans_root = plans_root;
        self.sessions = sessions;
        self.reload(cx);
    }

    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        self.tasks = load_tasks(&self.project, &self.plans_root);
        if self.selected.is_some_and(|ix| ix >= self.tasks.len()) {
            self.selected = None;
        }
        cx.notify();
    }

    fn selected_task(&self) -> Option<FloatTask> {
        self.selected.and_then(|ix| self.tasks.get(ix)).cloned()
    }
}

impl EventEmitter<Event> for ProjectFloat {}
impl Focusable for ProjectFloat {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ProjectFloat {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let project_name = self
            .project
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.project.display().to_string());
        let mut ui = div()
            .id("project-float")
            .key_context("ProjectFloat")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(background_base())
            .text_color(content(0.85));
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
                        .child(format!("Project · {project_name}")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(content(0.5))
                        .child(self.project.display().to_string()),
                )
                .child(mini_button(
                    cx,
                    "project-float-close".to_string(),
                    "Close".to_string(),
                    |_this, cx| cx.emit(Event::Close),
                )),
        );
        let mut body = div()
            .id("project-float-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap_2()
            .p_3();
        if self.tasks.is_empty() {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child("No open tasks in this project. Add beads or a TODO.md, or run /captain in a chat — plan tasks appear here too."),
            );
        }
        for group in [0u8, 1, 2] {
            let indexed: Vec<(usize, &FloatTask)> = self
                .tasks
                .iter()
                .enumerate()
                .filter(|(_, task)| task.group == group)
                .collect();
            if indexed.is_empty() {
                continue;
            }
            body = body.child(
                div()
                    .text_size(px(12.))
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(content(0.6))
                    .child(format!("{} ({})", group_name(group), indexed.len())),
            );
            for (ix, task) in indexed {
                let selected = self.selected == Some(ix);
                body = body.child(
                    div()
                        .id(format!("project-float-task-{ix}"))
                        .role(Role::Button)
                        .aria_label(task.title.clone())
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(8.))
                        .py(px(5.))
                        .rounded_md()
                        .cursor_pointer()
                        .when(selected, |div| div.bg(content(0.12)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(12.))
                                .child(task.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child(task.meta.clone()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected = Some(ix);
                            cx.notify();
                        })),
                );
            }
        }
        ui = ui.child(body);
        // Action bar
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px(px(12.))
            .py(px(10.))
            .border_t_1()
            .border_color(content(0.08));
        bar = bar.child(mini_button(
            cx,
            "project-float-delegate".to_string(),
            "Delegate to worker".to_string(),
            |this, cx| {
                if let Some(task) = this.selected_task() {
                    cx.emit(Event::Delegate(task));
                }
            },
        ));
        bar = bar.child(mini_button(
            cx,
            "project-float-done".to_string(),
            "Mark done".to_string(),
            |this, cx| {
                if let Some(task) = this.selected_task() {
                    cx.emit(Event::MarkDone(task));
                }
            },
        ));
        if !self.sessions.is_empty() {
            bar = bar.child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.5))
                    .child("Assign to:"),
            );
            for (session_id, title) in self.sessions.iter().take(8) {
                let session_id = *session_id;
                let label: String = title.chars().take(22).collect();
                bar = bar.child(mini_button(
                    cx,
                    format!("project-float-assign-{session_id}"),
                    label,
                    move |this, cx| {
                        if let Some(task) = this.selected_task() {
                            cx.emit(Event::Assign { session_id, task });
                        }
                    },
                ));
            }
        }
        ui.child(bar).into_any_element()
    }
}
