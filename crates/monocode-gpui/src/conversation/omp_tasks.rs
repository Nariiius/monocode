use super::*;
use gpui::{AnyElement, Context, Role, div, prelude::*, px, rgb};
use monocode_core::{
    provider::{self, Kind},
    tool::{
        ToolCall,
        tasks::{Panel, TaskList, TaskStatus},
    },
};
use serde_json::{Value, json};

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct CapturedBinding {
    pub provider: String,
    pub provider_id: Option<String>,
    pub account_id: String,
    pub external_session: Option<String>,
}

pub(crate) struct PhaseEditor {
    pub name_input: Entity<input::Input>,
    pub tasks: Vec<TaskEditor>,
    pub raw: serde_json::Map<String, Value>,
}

pub(crate) struct TaskEditor {
    pub content_input: Entity<input::Input>,
    pub status: TaskStatus,
    pub blocker_input: Entity<input::Input>,
    pub show_blocker: bool,
    pub raw: serde_json::Map<String, Value>,
}

impl TaskEditor {
    pub fn cycle_status(&mut self) {
        self.status = match self.status {
            TaskStatus::Pending => TaskStatus::InProgress,
            TaskStatus::InProgress => TaskStatus::Completed,
            TaskStatus::Completed => TaskStatus::Blocked,
            TaskStatus::Blocked => TaskStatus::Abandoned,
            TaskStatus::Abandoned | TaskStatus::Cancelled => TaskStatus::Pending,
        };
        if self.status == TaskStatus::Blocked {
            self.show_blocker = true;
        }
    }
}

pub(crate) fn status_as_str(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Pending => "pending",
        TaskStatus::InProgress => "in_progress",
        TaskStatus::Completed => "completed",
        TaskStatus::Abandoned | TaskStatus::Cancelled => "abandoned",
        TaskStatus::Blocked => "blocked",
    }
}

pub(crate) fn status_icon_and_color(
    status: TaskStatus,
) -> (&'static str, gpui::Hsla, &'static str) {
    match status {
        TaskStatus::Completed => ("check", rgb(0x6ee7b7).into(), "Completed"),
        TaskStatus::InProgress => ("circle-dashed", rgb(0x7dd3fc).into(), "In progress"),
        TaskStatus::Blocked => ("alert-circle", rgb(0xfbbf24).into(), "Blocked"),
        TaskStatus::Abandoned | TaskStatus::Cancelled => ("minus", content(0.35), "Abandoned"),
        TaskStatus::Pending => ("context-ring", content(0.35), "Pending"),
    }
}

#[derive(Default)]
pub(crate) struct State {
    pub open: bool,
    pub anchor: AnchorSlot,
    pub loading: bool,
    pub saving: bool,
    pub error: Option<String>,
    pub captured_binding: Option<CapturedBinding>,
    pub confirmed_phases: Vec<Value>,
    pub phases: Vec<PhaseEditor>,
}

impl State {
    pub fn progress_counts(&self) -> (usize, usize) {
        let mut done = 0;
        let mut total = 0;
        for phase in &self.phases {
            for task in &phase.tasks {
                if task.status == TaskStatus::Completed {
                    done += 1;
                }
                if !matches!(task.status, TaskStatus::Cancelled | TaskStatus::Abandoned) {
                    total += 1;
                }
            }
        }
        (done, total)
    }

    pub fn cycle_status(&mut self, p_idx: usize, t_idx: usize) {
        if let Some(phase) = self.phases.get_mut(p_idx)
            && let Some(task) = phase.tasks.get_mut(t_idx)
        {
            task.cycle_status();
        }
    }

    pub fn toggle_blocker(&mut self, p_idx: usize, t_idx: usize) {
        if let Some(phase) = self.phases.get_mut(p_idx)
            && let Some(task) = phase.tasks.get_mut(t_idx)
        {
            task.show_blocker = !task.show_blocker;
        }
    }

    pub fn remove_task(&mut self, p_idx: usize, t_idx: usize) {
        if let Some(phase) = self.phases.get_mut(p_idx)
            && t_idx < phase.tasks.len()
        {
            phase.tasks.remove(t_idx);
        }
    }

    pub fn remove_phase(&mut self, p_idx: usize) {
        if p_idx < self.phases.len() {
            self.phases.remove(p_idx);
        }
    }

    pub fn add_task(&mut self, p_idx: usize, cx: &mut Context<Conversation>) {
        if let Some(phase) = self.phases.get_mut(p_idx) {
            let content_input = cx.new(|cx| {
                input::Input::field("Task description", "Task description", content(0.4), cx)
            });
            let blocker_input = cx.new(|cx| {
                input::Input::field("Blocker details", "Blocker details", content(0.4), cx)
            });
            let mut raw = serde_json::Map::new();
            raw.insert("content".into(), Value::String(String::new()));
            raw.insert("status".into(), Value::String("pending".into()));
            phase.tasks.push(TaskEditor {
                content_input,
                status: TaskStatus::Pending,
                blocker_input,
                show_blocker: false,
                raw,
            });
        }
    }

    pub fn add_phase(&mut self, cx: &mut Context<Conversation>) {
        let name_input = cx.new(|cx| {
            let mut input = input::Input::field("Phase name", "Phase name", content(0.4), cx);
            input.set_text("New Phase".into(), cx);
            input
        });
        let mut raw = serde_json::Map::new();
        raw.insert("name".into(), Value::String("New Phase".into()));
        raw.insert("tasks".into(), Value::Array(Vec::new()));
        self.phases.push(PhaseEditor {
            name_input,
            tasks: Vec::new(),
            raw,
        });
    }

    pub fn install_phases(&mut self, phases_val: &Value, cx: &mut Context<Conversation>) {
        let phases_arr = match phases_val.as_array() {
            Some(arr) => arr.clone(),
            None => Vec::new(),
        };
        self.confirmed_phases = phases_arr.clone();
        self.phases.clear();
        for phase_val in &phases_arr {
            let name = phase_val["name"].as_str().unwrap_or("").to_string();
            let raw_phase = phase_val.as_object().cloned().unwrap_or_default();
            let name_input = cx.new(|cx| {
                let mut input = input::Input::field("Phase name", "Phase name", content(0.4), cx);
                input.set_text(name, cx);
                input
            });
            let mut tasks = Vec::new();
            if let Some(tasks_arr) = phase_val["tasks"].as_array() {
                for task_val in tasks_arr {
                    let content_text = task_val["content"].as_str().unwrap_or("").to_string();
                    let status_str = task_val["status"].as_str().unwrap_or("pending");
                    let status = TaskStatus::parse(status_str);
                    let blocker_text = task_val["blocker"].as_str().unwrap_or("").to_string();
                    let raw_task = task_val.as_object().cloned().unwrap_or_default();
                    let content_input = cx.new(|cx| {
                        let mut input = input::Input::field(
                            "Task description",
                            "Task description",
                            content(0.4),
                            cx,
                        );
                        input.set_text(content_text, cx);
                        input
                    });
                    let blocker_input = cx.new(|cx| {
                        let mut input = input::Input::field(
                            "Blocker details",
                            "Blocker details",
                            content(0.4),
                            cx,
                        );
                        input.set_text(blocker_text.clone(), cx);
                        input
                    });
                    let show_blocker = !blocker_text.is_empty() || status == TaskStatus::Blocked;
                    tasks.push(TaskEditor {
                        content_input,
                        status,
                        blocker_input,
                        show_blocker,
                        raw: raw_task,
                    });
                }
            }
            self.phases.push(PhaseEditor {
                name_input,
                tasks,
                raw: raw_phase,
            });
        }
    }

    pub fn serialize_for_save(&self, cx: &gpui::App) -> Result<(Value, Value), String> {
        let expected_before = Value::Array(self.confirmed_phases.clone());
        let mut edited_phases = Vec::new();

        for phase in &self.phases {
            let name = phase.name_input.read(cx).content.trim().to_string();
            if name.is_empty() {
                return Err("A task phase needs a name".into());
            }
            let mut phase_obj = phase.raw.clone();
            phase_obj.insert("name".into(), Value::String(name));

            let mut tasks_arr = Vec::new();
            for task in &phase.tasks {
                let content = task.content_input.read(cx).content.trim().to_string();
                if content.is_empty() {
                    return Err("A task cannot have empty content".into());
                }
                let mut task_obj = task.raw.clone();
                task_obj.insert("content".into(), Value::String(content));
                task_obj.insert(
                    "status".into(),
                    Value::String(status_as_str(task.status).into()),
                );
                let blocker = task.blocker_input.read(cx).content.trim().to_string();
                if !blocker.is_empty() {
                    task_obj.insert("blocker".into(), Value::String(blocker));
                } else {
                    task_obj.remove("blocker");
                }
                tasks_arr.push(Value::Object(task_obj));
            }
            phase_obj.insert("tasks".into(), Value::Array(tasks_arr));
            edited_phases.push(Value::Object(phase_obj));
        }

        Ok((expected_before, Value::Array(edited_phases)))
    }
}

impl Conversation {
    pub(crate) fn is_omp(&self) -> bool {
        Kind::from_id(&self.summary.provider) == Kind::Omp
    }

    pub(super) fn omp_tasks_button(&self, cx: &mut Context<Self>) -> AnyElement {
        bar_trigger("omp-tasks-trigger", "list-bullet", "Tasks".into())
            .aria_label("Edit tasks")
            .aria_expanded(self.omp_tasks.open)
            .child(self.omp_tasks.anchor.probe())
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_omp_tasks(cx);
            }))
            .into_any_element()
    }

    pub(crate) fn toggle_omp_tasks(&mut self, cx: &mut Context<Self>) {
        if self.omp_tasks.open {
            self.close_omp_tasks(cx);
        } else {
            self.open_omp_tasks(cx);
        }
    }

    pub(crate) fn open_omp_tasks(&mut self, cx: &mut Context<Self>) {
        if !self.is_omp() {
            return;
        }
        if self.fork_pending || !self.can_duplicate(cx) {
            self.status = "Task editor requires a settled local session".into();
            cx.notify();
            return;
        }
        self.menu = None;
        self.monitor.open = false;
        self.omp_tasks.open = true;
        self.omp_tasks.loading = true;
        self.omp_tasks.error = None;
        self.omp_tasks.captured_binding = Some(CapturedBinding {
            provider: self.summary.provider.clone(),
            provider_id: self.summary.provider_id.clone(),
            account_id: self.settings.account.id.clone(),
            external_session: self
                .settings
                .external_session
                .as_ref()
                .map(|b| b.session_id.clone()),
        });
        self.fork_pending = true;

        let kind = Kind::Omp;
        let binary = match provider::resolve(kind) {
            Some(b) => b,
            None => {
                self.fork_pending = false;
                self.omp_tasks.loading = false;
                self.omp_tasks.error = Some("Provider executable is unavailable".into());
                cx.notify();
                return;
            }
        };
        let mut settings = self.settings.clone();
        settings.environment.extend(self.app_environment.clone());
        let cwd = std::path::PathBuf::from(self.execution_cwd());
        let request = provider::Request {
            kind,
            binary,
            cwd,
            provider_id: self.summary.provider_id.clone(),
            model: self.model.clone(),
            prompt: String::new(),
            settings,
        };

        let work = cx
            .background_executor()
            .spawn(async move { provider::omp_todos(request, None) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.fork_pending = false;
                this.omp_tasks.loading = false;
                match result {
                    Ok(phases_val) => {
                        this.omp_tasks.install_phases(&phases_val, cx);
                    }
                    Err(err) => {
                        this.omp_tasks.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn close_omp_tasks(&mut self, cx: &mut Context<Self>) {
        self.omp_tasks.open = false;
        self.omp_tasks.error = None;
        cx.notify();
    }

    pub(crate) fn save_omp_tasks(&mut self, cx: &mut Context<Self>) {
        if self.omp_tasks.saving || self.omp_tasks.loading {
            return;
        }
        let current_binding = CapturedBinding {
            provider: self.summary.provider.clone(),
            provider_id: self.summary.provider_id.clone(),
            account_id: self.settings.account.id.clone(),
            external_session: self
                .settings
                .external_session
                .as_ref()
                .map(|b| b.session_id.clone()),
        };
        if self.busy || self.fork_pending || !self.can_duplicate(cx) {
            self.omp_tasks.error = Some("Session is busy; cannot save tasks right now".into());
            cx.notify();
            return;
        }
        if self.omp_tasks.captured_binding.as_ref() != Some(&current_binding) {
            self.omp_tasks.error = Some(
                "Provider or account binding changed while editing; tasks were preserved".into(),
            );
            cx.notify();
            return;
        }

        let (expected_before, edited_phases) = match self.omp_tasks.serialize_for_save(cx) {
            Ok(res) => res,
            Err(validation_err) => {
                self.omp_tasks.error = Some(validation_err);
                cx.notify();
                return;
            }
        };

        let kind = Kind::Omp;
        let binary = match provider::resolve(kind) {
            Some(b) => b,
            None => {
                self.omp_tasks.error = Some("Provider executable is unavailable".into());
                cx.notify();
                return;
            }
        };

        self.fork_pending = true;
        self.omp_tasks.saving = true;
        self.omp_tasks.error = None;

        let mut settings = self.settings.clone();
        settings.environment.extend(self.app_environment.clone());
        let cwd = std::path::PathBuf::from(self.execution_cwd());
        let request = provider::Request {
            kind,
            binary,
            cwd,
            provider_id: self.summary.provider_id.clone(),
            model: self.model.clone(),
            prompt: String::new(),
            settings,
        };

        let work = cx.background_executor().spawn(async move {
            provider::omp_todos(request, Some((expected_before, edited_phases)))
        });

        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.fork_pending = false;
                this.omp_tasks.saving = false;
                match result {
                    Ok(confirmed_phases) => {
                        this.omp_tasks.install_phases(&confirmed_phases, cx);
                        this.omp_tasks.error = None;
                        this.update_transcript_task_snapshot(&confirmed_phases, cx);
                    }
                    Err(err) => {
                        this.omp_tasks.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn update_transcript_task_snapshot(
        &mut self,
        confirmed_phases: &Value,
        cx: &mut Context<Self>,
    ) {
        if let Some(list) = TaskList::from_value(&json!({ "phases": confirmed_phases })) {
            self.transcript.update(cx, |view, cx| {
                if let Some(idx) = view.history_rows().iter().rposition(|r| {
                    r.role == "tool"
                        && serde_json::from_str::<ToolCall>(&r.text)
                            .ok()
                            .is_some_and(|call| matches!(call.panel(), Some(Panel::Tasks(_))))
                }) && let Ok(mut call) =
                    serde_json::from_str::<ToolCall>(&view.history_rows()[idx].text)
                {
                    call.panel = Some(Panel::Tasks(list.clone()));
                    call.input = serde_json::to_string(&json!({ "phases": confirmed_phases }))
                        .unwrap_or_default();
                    if let Ok(serialized) = serde_json::to_string(&call) {
                        let mut updated_row = view.history_rows()[idx].clone();
                        updated_row.text = serialized;
                        view.patch(idx, vec![updated_row.clone()], cx);
                        if let Ok(mut store) = locked(&self.store) {
                            let _ = store.write_rows(self.summary.id, idx, &[updated_row]);
                        }
                    }
                }
            });
        }
    }

    pub(super) fn omp_tasks_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.omp_tasks.open {
            return None;
        }
        let weak = cx.entity().downgrade();
        let panel = popover(
            "omp-tasks-panel",
            Anchor::Slot(self.omp_tasks.anchor.clone()),
        )
        .side(Side::Top)
        .width(500.)
        .height(540.)
        .on_dismiss(move |_, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.close_omp_tasks(cx);
            });
        });

        let (done, total) = self.omp_tasks.progress_counts();
        let progress_label = if total > 0 && done == total {
            "Complete".into()
        } else {
            format!("{done} of {total}")
        };

        let mut body = div()
            .id("omp-tasks-panel-content")
            .role(Role::Group)
            .aria_label("OMP Tasks")
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(12.))
            .text_color(content(0.85));

        // Header
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .p_3()
                .border_b_1()
                .border_color(content(0.1))
                .child(icon("list-bullet", 16.).text_color(content(0.6)))
                .child(
                    div()
                        .flex_1()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child("Tasks"),
                )
                .child(
                    div()
                        .rounded_full()
                        .px_2()
                        .py_0p5()
                        .bg(content(0.08))
                        .text_size(px(10.))
                        .text_color(content(0.6))
                        .child(progress_label),
                )
                .child(
                    div()
                        .id("omp-tasks-header-close")
                        .role(Role::Button)
                        .aria_label("Close tasks")
                        .cursor_pointer()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .text_color(content(0.5))
                        .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                        .child(icon("x", 12.))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.close_omp_tasks(cx);
                        })),
                ),
        );

        // Error message banner if any
        if let Some(err) = &self.omp_tasks.error {
            body = body.child(
                div()
                    .mx_3()
                    .mt_2()
                    .p_2()
                    .rounded_md()
                    .bg(content(0.08))
                    .border_1()
                    .border_color(rgb(0xef4444))
                    .text_size(px(11.))
                    .text_color(rgb(0xf87171))
                    .child(err.clone()),
            );
        }

        // Scrollable content area
        let mut content_area = div()
            .id("omp-tasks-scroll-list")
            .flex_1()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .gap_3();

        if self.omp_tasks.loading {
            content_area = content_area.child(
                div()
                    .py_8()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(content(0.5))
                    .child("Loading tasks from OMP…"),
            );
        } else if self.omp_tasks.phases.is_empty() {
            content_area = content_area.child(
                div()
                    .py_8()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(content(0.5))
                    .child("No task phases defined. Add a phase to get started."),
            );
        } else {
            for (p_idx, phase) in self.omp_tasks.phases.iter().enumerate() {
                let mut phase_box = div()
                    .id(gpui::SharedString::from(format!("omp-phase-box-{p_idx}")))
                    .p_2p5()
                    .rounded_md()
                    .border_1()
                    .border_color(content(0.12))
                    .bg(content(0.02))
                    .flex()
                    .flex_col()
                    .gap_2();

                // Phase Header
                let phase_header = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded_md()
                            .border_1()
                            .border_color(content(0.15))
                            .bg(content(0.04))
                            .child(phase.name_input.clone()),
                    )
                    .child(
                        div()
                            .id(gpui::SharedString::from(format!(
                                "omp-remove-phase-{p_idx}"
                            )))
                            .role(Role::Button)
                            .aria_label("Remove phase")
                            .cursor_pointer()
                            .size(px(24.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .text_color(content(0.4))
                            .hover(|s| s.bg(content(0.08)).text_color(content(0.9)))
                            .child(icon("trash", 13.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.omp_tasks.remove_phase(p_idx);
                                cx.notify();
                            })),
                    );
                phase_box = phase_box.child(phase_header);

                // Tasks in phase
                for (t_idx, task) in phase.tasks.iter().enumerate() {
                    let (glyph, color, status_label) = status_icon_and_color(task.status);
                    let has_blocker = task.show_blocker || task.status == TaskStatus::Blocked;

                    let mut task_card = div()
                        .id(gpui::SharedString::from(format!(
                            "omp-task-card-{p_idx}-{t_idx}"
                        )))
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(content(0.08))
                        .bg(content(0.03))
                        .flex()
                        .flex_col()
                        .gap_1p5();

                    let task_main = div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "omp-status-btn-{p_idx}-{t_idx}"
                                )))
                                .role(Role::Button)
                                .aria_label(format!("Status: {status_label}. Click to cycle."))
                                .cursor_pointer()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .bg(content(0.06))
                                .hover(|s| s.bg(content(0.1)))
                                .child(icon(glyph, 12.).text_color(color))
                                .child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(color)
                                        .child(status_label),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.omp_tasks.cycle_status(p_idx, t_idx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded_md()
                                .border_1()
                                .border_color(content(0.12))
                                .bg(content(0.04))
                                .child(task.content_input.clone()),
                        )
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "omp-blocker-toggle-{p_idx}-{t_idx}"
                                )))
                                .role(Role::Button)
                                .aria_label("Toggle blocker note")
                                .cursor_pointer()
                                .size(px(22.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .text_color(if has_blocker {
                                    rgb(0xfbbf24).into()
                                } else {
                                    content(0.35)
                                })
                                .hover(|s| s.bg(content(0.08)).text_color(content(0.9)))
                                .child(icon("alert-circle", 12.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.omp_tasks.toggle_blocker(p_idx, t_idx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id(gpui::SharedString::from(format!(
                                    "omp-task-remove-{p_idx}-{t_idx}"
                                )))
                                .role(Role::Button)
                                .aria_label("Remove task")
                                .cursor_pointer()
                                .size(px(22.))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .text_color(content(0.35))
                                .hover(|s| s.bg(content(0.08)).text_color(content(0.9)))
                                .child(icon("x", 12.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.omp_tasks.remove_task(p_idx, t_idx);
                                    cx.notify();
                                })),
                        );

                    task_card = task_card.child(task_main);

                    if has_blocker {
                        task_card = task_card.child(
                            div()
                                .pl_4()
                                .flex()
                                .items_center()
                                .gap_1p5()
                                .child(
                                    div()
                                        .text_size(px(10.))
                                        .text_color(rgb(0xfbbf24))
                                        .child("Blocker:"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .px(px(6.))
                                        .py(px(1.5))
                                        .rounded_md()
                                        .border_1()
                                        .border_color(content(0.12))
                                        .bg(content(0.03))
                                        .child(task.blocker_input.clone()),
                                ),
                        );
                    }

                    phase_box = phase_box.child(task_card);
                }

                // Add task in phase
                phase_box = phase_box.child(
                    div()
                        .id(gpui::SharedString::from(format!("omp-add-task-{p_idx}")))
                        .role(Role::Button)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .text_size(px(11.))
                        .text_color(content(0.55))
                        .hover(|s| s.bg(content(0.06)).text_color(content(0.9)))
                        .child(icon("plus", 11.))
                        .child("Add task")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.omp_tasks.add_task(p_idx, cx);
                            cx.notify();
                        })),
                );

                content_area = content_area.child(phase_box);
            }
        }

        // Add Phase button
        content_area = content_area.child(
            div()
                .id("omp-add-phase-btn")
                .role(Role::Button)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .gap_1()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(content(0.15))
                .text_size(px(12.))
                .text_color(content(0.6))
                .hover(|s| s.bg(content(0.05)).text_color(content(1.)))
                .child(icon("plus", 13.))
                .child("Add Phase")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.omp_tasks.add_phase(cx);
                    cx.notify();
                })),
        );

        body = body.child(content_area);

        // Footer with Cancel and Save
        let footer = div()
            .p_3()
            .border_t_1()
            .border_color(content(0.1))
            .flex()
            .items_center()
            .justify_end()
            .gap_2()
            .child(
                div()
                    .id("omp-tasks-cancel-btn")
                    .role(Role::Button)
                    .cursor_pointer()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .text_size(px(12.))
                    .text_color(content(0.7))
                    .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
                    .child("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_omp_tasks(cx);
                    })),
            )
            .child(
                div()
                    .id("omp-tasks-save-btn")
                    .role(Role::Button)
                    .cursor_pointer()
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .text_size(px(12.))
                    .bg(accent_color())
                    .text_color(rgb(0xffffff))
                    .hover(|s| s.opacity(0.9))
                    .when(self.omp_tasks.saving, |d| d.opacity(0.5).cursor_default())
                    .child(if self.omp_tasks.saving {
                        "Saving…"
                    } else {
                        "Save"
                    })
                    .when(!self.omp_tasks.saving, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.save_omp_tasks(cx);
                        }))
                    }),
            );

        body = body.child(footer);

        Some(panel.child(body).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monocode_core::store::Store;
    use std::sync::Mutex;

    #[gpui::test]
    fn omp_tasks_availability_and_busy_guards(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            crate::popover::bind(cx);
        });
        let store = Store::open(Path::new(":memory:")).unwrap();
        let summary_claude = store.create("claude", "/project").unwrap();
        let summary_omp = store.create("omp", "/project").unwrap();
        let db = Arc::new(Mutex::new(store));

        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary_claude, db.clone(), cx))
            })
            .unwrap()
        });

        // Non-OMP session
        window
            .update(cx, |chat, _, cx| {
                chat.loaded = true;
                assert!(!chat.is_omp());
                assert!(!chat.omp_tasks.open);
                chat.open_omp_tasks(cx);
                assert!(!chat.omp_tasks.open);
            })
            .unwrap();

        // Switch to OMP
        let window_omp = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary_omp, db.clone(), cx))
            })
            .unwrap()
        });

        window_omp
            .update(cx, |chat, _, cx| {
                chat.loaded = true;
                assert!(chat.is_omp());
                assert!(chat.can_duplicate(cx));

                // Busy session guards
                chat.busy = true;
                assert!(!chat.can_duplicate(cx));
                chat.open_omp_tasks(cx);
                assert!(!chat.omp_tasks.open);
                assert!(chat.status.contains("settled"));

                chat.busy = false;
                chat.fork_pending = true;
                chat.open_omp_tasks(cx);
                assert!(!chat.omp_tasks.open);
            })
            .unwrap();
    }

    #[gpui::test]
    fn omp_tasks_editing_and_preserving_raw_fields(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            crate::popover::bind(cx);
        });
        let store = Store::open(Path::new(":memory:")).unwrap();
        let summary = store.create("omp", "/project").unwrap();
        let db = Arc::new(Mutex::new(store));
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db.clone(), cx))
            })
            .unwrap()
        });

        window
            .update(cx, |chat, _, cx| {
                chat.loaded = true;
                let mock_raw = json!([
                    {
                        "name": "Phase One",
                        "custom_phase_id": 999,
                        "tasks": [
                            {
                                "content": "Initial task",
                                "status": "pending",
                                "native_task_tag": "tag-1"
                            }
                        ]
                    }
                ]);

                chat.omp_tasks.install_phases(&mock_raw, cx);
                assert_eq!(chat.omp_tasks.phases.len(), 1);
                assert_eq!(chat.omp_tasks.phases[0].tasks.len(), 1);

                // Cycle status
                chat.omp_tasks.cycle_status(0, 0);
                assert_eq!(
                    chat.omp_tasks.phases[0].tasks[0].status,
                    TaskStatus::InProgress
                );

                // Add blocker note
                chat.omp_tasks.phases[0].tasks[0]
                    .blocker_input
                    .update(cx, |input, cx| {
                        input.set_text("Waiting for upstream approval".into(), cx);
                    });

                // Add second task
                chat.omp_tasks.add_task(0, cx);
                assert_eq!(chat.omp_tasks.phases[0].tasks.len(), 2);
                chat.omp_tasks.phases[0].tasks[1]
                    .content_input
                    .update(cx, |input, cx| {
                        input.set_text("Second task item".into(), cx);
                    });
                chat.omp_tasks.cycle_status(0, 1); // in_progress
                chat.omp_tasks.cycle_status(0, 1); // completed
                assert_eq!(
                    chat.omp_tasks.phases[0].tasks[1].status,
                    TaskStatus::Completed
                );

                // Add second phase
                chat.omp_tasks.add_phase(cx);
                assert_eq!(chat.omp_tasks.phases.len(), 2);
                chat.omp_tasks.phases[1].name_input.update(cx, |input, cx| {
                    input.set_text("Phase Two".into(), cx);
                });

                // Serialize for save
                let (before, after) = chat.omp_tasks.serialize_for_save(cx).unwrap();
                assert_eq!(before, mock_raw);

                let phases = after.as_array().unwrap();
                assert_eq!(phases.len(), 2);

                // Phase 1 preserves custom_phase_id
                assert_eq!(phases[0]["custom_phase_id"], 999);
                assert_eq!(phases[0]["name"], "Phase One");

                let tasks_p1 = phases[0]["tasks"].as_array().unwrap();
                assert_eq!(tasks_p1.len(), 2);

                // Task 1 preserves native_task_tag
                assert_eq!(tasks_p1[0]["native_task_tag"], "tag-1");
                assert_eq!(tasks_p1[0]["content"], "Initial task");
                assert_eq!(tasks_p1[0]["status"], "in_progress");
                assert_eq!(tasks_p1[0]["blocker"], "Waiting for upstream approval");

                // Task 2
                assert_eq!(tasks_p1[1]["content"], "Second task item");
                assert_eq!(tasks_p1[1]["status"], "completed");

                // Phase 2
                assert_eq!(phases[1]["name"], "Phase Two");
                assert_eq!(phases[1]["tasks"].as_array().unwrap().len(), 0);

                // Progress counts
                let (done, total) = chat.omp_tasks.progress_counts();
                assert_eq!(done, 1);
                assert_eq!(total, 2);

                // Remove task
                chat.omp_tasks.remove_task(0, 1);
                assert_eq!(chat.omp_tasks.phases[0].tasks.len(), 1);

                // Remove phase
                chat.omp_tasks.remove_phase(1);
                assert_eq!(chat.omp_tasks.phases.len(), 1);
            })
            .unwrap();
    }

    #[gpui::test]
    fn omp_tasks_cancel_binding_guards_and_error_handling(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            input::bind(cx);
            crate::popover::bind(cx);
        });
        let store = Store::open(Path::new(":memory:")).unwrap();
        let summary = store.create("omp", "/project").unwrap();
        let db = Arc::new(Mutex::new(store));

        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| Conversation::new(summary, db.clone(), cx))
            })
            .unwrap()
        });

        window.update(cx, |chat, _, cx| {
            chat.loaded = true;
            let initial = json!([{"name": "Initial", "tasks": [{"content": "Task 1", "status": "pending"}]}]);
            chat.omp_tasks.install_phases(&initial, cx);
            chat.omp_tasks.open = true;

            // Capture binding
            chat.omp_tasks.captured_binding = Some(CapturedBinding {
                provider: chat.summary.provider.clone(),
                provider_id: chat.summary.provider_id.clone(),
                account_id: chat.settings.account.id.clone(),
                external_session: None,
            });

            // Edit phase
            chat.omp_tasks.phases[0].name_input.update(cx, |input, cx| {
                input.set_text("Changed name".into(), cx);
            });

            // Changing account binding rejects save and preserves edits
            chat.settings.account.id = "different-account".into();
            chat.save_omp_tasks(cx);
            assert!(chat.omp_tasks.error.as_ref().unwrap().contains("binding changed"));
            assert_eq!(chat.omp_tasks.phases[0].name_input.read(cx).content, "Changed name");
            assert_eq!(chat.omp_tasks.confirmed_phases, initial.as_array().unwrap().clone());

            // Reset account and test session busy on save
            chat.settings.account.id = "default".into();
            chat.omp_tasks.captured_binding = Some(CapturedBinding {
                provider: chat.summary.provider.clone(),
                provider_id: chat.summary.provider_id.clone(),
                account_id: "default".into(),
                external_session: None,
            });
            chat.busy = true;
            chat.save_omp_tasks(cx);
            assert!(chat.omp_tasks.error.as_ref().unwrap().contains("busy"));
            assert_eq!(chat.omp_tasks.phases[0].name_input.read(cx).content, "Changed name");

            // Cancel closes editor without saving and preserves confirmed data
            chat.busy = false;
            chat.close_omp_tasks(cx);
            assert!(!chat.omp_tasks.open);
            assert_eq!(chat.omp_tasks.confirmed_phases, initial.as_array().unwrap().clone());
        }).unwrap();
    }
}
