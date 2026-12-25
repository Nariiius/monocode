//! Task Board (ETA parity): Captain orchestration plans drawn as
//! dependency step columns. Chat stays for alignment; execution lives
//! here — Run/Done/Fail on a card drives the plan's coordinator, and
//! delegate tasks run in their own worktree workspace by default.
use super::*;
use gpui::EventEmitter;
use std::path::PathBuf;

pub(crate) enum Event {
    Close,
    Mark {
        plan_id: String,
        task_id: String,
        success: bool,
    },
    Run {
        plan_id: String,
    },
}

pub(crate) struct TaskBoard {
    root: PathBuf,
    plans: Vec<monocode_core::orchestrate::Plan>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

fn status_line(status: monocode_core::orchestrate::TaskStatus) -> (&'static str, f32) {
    use monocode_core::orchestrate::TaskStatus;
    match status {
        TaskStatus::Pending => ("waiting", 0.6),
        TaskStatus::Running => ("in progress", 0.13),
        TaskStatus::Done => ("done", 0.38),
        TaskStatus::Failed => ("failed", 0.0),
    }
}

fn kind_line(task: &monocode_core::orchestrate::PlanTask) -> String {
    use monocode_core::orchestrate::TaskKind;
    match &task.kind {
        TaskKind::Delegate {
            provider,
            model,
            mode,
        } => {
            let mode = if mode.trim().is_empty() {
                "worktree"
            } else {
                mode.as_str()
            };
            format!("worker · {provider} · {model} · {mode} workspace")
        }
        TaskKind::Session { session_id } => format!("session #{session_id}"),
        TaskKind::Manual => "manual".to_string(),
    }
}

/// Theme-chip button (MonoCode design system: hairline border, tone fill).
fn mini_button<F>(
    cx: &mut Context<TaskBoard>,
    id: String,
    label: impl Into<gpui::SharedString>,
    tone: crate::theme::Chip,
    on_click: F,
) -> gpui::AnyElement
where
    F: Fn(&mut TaskBoard, &mut Context<TaskBoard>) + 'static,
{
    crate::theme::chip_button(id, None, label, tone)
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .into_any_element()
}

impl TaskBoard {
    pub(crate) fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            root,
            plans: Vec::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        };
        view.plans = monocode_core::orchestrate::load_plans(&view.root);
        view
    }

    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        self.plans = monocode_core::orchestrate::load_plans(&self.root);
        cx.notify();
    }
}

impl EventEmitter<Event> for TaskBoard {}
impl Focusable for TaskBoard {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TaskBoard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let total_tasks: usize = self.plans.iter().map(|plan| plan.tasks.len()).sum();
        let mut ui = div()
            .id("task-board-view")
            .key_context("TaskBoard")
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
                        .child("Task Board"),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(content(0.5))
                        .child(format!(
                            "{} plans · {} tasks",
                            self.plans.len(),
                            total_tasks
                        )),
                )
                .child(div().flex_1())
                .child(mini_button(
                    cx,
                    "task-board-refresh".to_string(),
                    "Refresh",
                    crate::theme::Chip::Quiet,
                    |this, cx| this.reload(cx),
                ))
                .child(div().w(px(4.)))
                .child(mini_button(
                    cx,
                    "task-board-close".to_string(),
                    "Close",
                    crate::theme::Chip::Quiet,
                    |_this, cx| cx.emit(Event::Close),
                )),
        );
        let mut body = div()
            .id("task-board-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap_4()
            .p_3();
        if self.plans.is_empty() {
            body = body.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child("No orchestration plans yet — try /captain <goal> in a chat and the plan will appear here."),
            );
        }
        for plan in self.plans.iter().rev().take(6) {
            let (done, total) = plan.progress();
            let ready_ids: Vec<&str> = plan.ready().iter().map(|task| task.id.as_str()).collect();
            let mut block = div().flex().flex_col().gap_2().child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(format!("● {}", plan.title)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(content(0.5))
                            .child(format!("{done}/{total} done")),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(content(0.5))
                            .child(plan.goal.clone()),
                    ),
            );
            let mut steps = div().flex().items_start().gap_2();
            for (level_ix, level) in plan.step_levels().iter().enumerate() {
                let mut column = div()
                    .w(px(240.))
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(content(0.6))
                            .child(format!("Step {} ({})", level_ix + 1, level.len())),
                    );
                for task_id in level {
                    let Some(task) = plan.tasks.iter().find(|task| &task.id == task_id) else {
                        continue;
                    };
                    let (label, hue) = status_line(task.status);
                    let is_ready = ready_ids.contains(&task.id.as_str());
                    let mut card = div()
                        .rounded_md()
                        .border_1()
                        .border_color(content(0.08))
                        .bg(content(0.04))
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .w(px(8.))
                                        .h(px(8.))
                                        .rounded_full()
                                        .bg(gpui::hsla(hue, 0.65, 0.55, 1.)),
                                )
                                .child(div().text_size(px(13.)).child(task.title.clone())),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child(format!("{label} · {}", kind_line(task))),
                        );
                    if !task.depends_on.is_empty() {
                        card = card.child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child(format!("waits for {}", task.depends_on.join(", "))),
                        );
                    }
                    if is_ready {
                        card = card.child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child("ready to run"),
                        );
                    }
                    if let Some(result) = &task.result {
                        card =
                            card.child(div().text_size(px(11.)).text_color(content(0.45)).child(
                                format!("result: {}", monocode_core::response::limit(result, 160)),
                            ));
                    }
                    let mut actions = div().flex().items_center().gap_1();
                    if matches!(
                        task.status,
                        monocode_core::orchestrate::TaskStatus::Pending
                            | monocode_core::orchestrate::TaskStatus::Running
                    ) {
                        if is_ready {
                            let plan_id = plan.id.clone();
                            actions = actions.child(mini_button(
                                cx,
                                format!("task-board-run-{}", task.id),
                                "Run",
                                crate::theme::Chip::Primary,
                                move |_this, cx| {
                                    cx.emit(Event::Run {
                                        plan_id: plan_id.clone(),
                                    })
                                },
                            ));
                        }
                        let plan_id = plan.id.clone();
                        let mark_task = task.id.clone();
                        actions = actions.child(mini_button(
                            cx,
                            format!("task-board-done-{}", task.id),
                            "Done",
                            crate::theme::Chip::Quiet,
                            move |_this, cx| {
                                cx.emit(Event::Mark {
                                    plan_id: plan_id.clone(),
                                    task_id: mark_task.clone(),
                                    success: true,
                                })
                            },
                        ));
                        let plan_id = plan.id.clone();
                        let mark_task = task.id.clone();
                        actions = actions.child(mini_button(
                            cx,
                            format!("task-board-fail-{}", task.id),
                            "Fail",
                            crate::theme::Chip::Danger,
                            move |_this, cx| {
                                cx.emit(Event::Mark {
                                    plan_id: plan_id.clone(),
                                    task_id: mark_task.clone(),
                                    success: false,
                                })
                            },
                        ));
                    }
                    card = card.child(actions);
                    column = column.child(card);
                }
                steps = steps.child(column);
                if level_ix + 1 < plan.step_levels().len() {
                    steps = steps.child(
                        div()
                            .pt(px(20.))
                            .text_size(px(14.))
                            .text_color(content(0.5))
                            .child("→"),
                    );
                }
            }
            block = block.child(steps);
            body = body.child(block);
        }
        if !self.plans.is_empty() {
            body = body.child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.45))
                    .child("Steps run left to right — a task starts when the tasks it waits for are done. Delegate tasks run in their own worktree workspace."),
            );
        }
        ui.child(body).into_any_element()
    }
}
