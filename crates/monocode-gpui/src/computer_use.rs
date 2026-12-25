//! Computer-use manager shares Monocode's application-page chrome, native
//! fields and quiet hover controls. No OS action runs while merely opening it.
use crate::{
    input::Input,
    pane_motion::{PaneReveal, PaneSlide},
    popover::AnchorSlot,
    theme::*,
};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, Role, ScrollHandle, SharedString, Subscription,
    Window, div, img, prelude::*, px,
};
use monocode_core::computer_use::{
    self as service, Action, AndroidCommand, Controller, Node, Permissions, SimulatorCommand,
    WindowInfo, Workflow,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Desktop,
    Ios,
    Android,
    Workflows,
}
pub(crate) struct ComputerUse {
    controller: Arc<Controller>,
    focus: FocusHandle,
    tab: Tab,
    tab_slide: Option<PaneSlide>,
    tab_bounds: AnchorSlot,
    bounds: AnchorSlot,
    windows_open: bool,
    desktop_commands: bool,
    body_reveal: Option<PaneReveal>,
    permissions_open: bool,
    permissions_slide: Option<PaneSlide>,
    permissions: Permissions,
    skills_status: Option<String>,
    windows: Vec<WindowInfo>,
    selected_window: Option<WindowInfo>,
    nodes: Vec<Node>,
    selected_node: Option<String>,
    text: Entity<Input>,
    secret: bool,
    url: Entity<Input>,
    application: Entity<Input>,
    x: Entity<Input>,
    y: Entity<Input>,
    width: Entity<Input>,
    height: Entity<Input>,
    permission_package: Entity<Input>,
    permission_name: Entity<Input>,
    log_filters: Entity<Input>,
    log_lines: Entity<Input>,
    end_x: Entity<Input>,
    end_y: Entity<Input>,
    duration: Entity<Input>,
    devices: Value,
    selected_device: Option<String>,
    workflows: Vec<(PathBuf, Workflow)>,
    status: String,
    busy: bool,
    generation: u64,
    /// The data directory, where agent access requests are answered.
    data_root: PathBuf,
    /// An approved request for one application, waiting for the window list.
    agent_request: Option<(String, String)>,
    capture: Option<PathBuf>,
    inspection: Option<String>,
    server: Option<service::Server>,
    scroll: ScrollHandle,
    _subscriptions: Vec<Subscription>,
    visible: bool,
    _tick: Option<gpui::Task<()>>,
}
impl Drop for ComputerUse {
    fn drop(&mut self) {
        self.controller.stop();
    }
}
impl Focusable for ComputerUse {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}
impl ComputerUse {
    pub(crate) fn new(root: PathBuf, cx: &mut Context<Self>) -> Self {
        let field = |label: &str, placeholder: &str, cx: &mut Context<Self>| {
            cx.new(|cx| Input::field(label, placeholder, content(0.4), cx))
        };
        let data_root = root.clone();
        let mut this = Self {
            data_root,
            agent_request: None,
            controller: Controller::new(root),
            focus: cx.focus_handle(),
            tab: Tab::Desktop,
            tab_slide: None,
            tab_bounds: AnchorSlot::default(),
            bounds: AnchorSlot::default(),
            windows_open: false,
            desktop_commands: false,
            body_reveal: None,
            permissions_open: false,
            permissions_slide: None,
            permissions: service::permissions(),
            skills_status: None,
            windows: vec![],
            selected_window: None,
            nodes: vec![],
            selected_node: None,
            text: field("Text", "Text for selected control", cx),
            secret: false,
            url: field("URL", "https://…", cx),
            application: field("Application", "Bundle ID / component", cx),
            x: field("X", "0", cx),
            y: field("Y", "0", cx),
            width: field("Width", "800", cx),
            height: field("Height", "600", cx),
            permission_package: field("Android package", "com.example.app", cx),
            permission_name: field("Runtime permission", "android.permission.CAMERA", cx),
            log_filters: field("Log filters", "*:W or MyApp:D *:S", cx),
            log_lines: field("Log line count", "200", cx),
            end_x: field("End X", "100", cx),
            end_y: field("End Y", "100", cx),
            duration: field("Gesture milliseconds", "300", cx),
            devices: json!({}),
            selected_device: None,
            workflows: vec![],
            status: String::new(),
            busy: false,
            generation: 0,
            capture: None,
            inspection: None,
            server: None,
            scroll: ScrollHandle::new(),
            _subscriptions: vec![],
            visible: true,
            _tick: None,
        };
        cx.on_release(|this, cx| {
            if let Some(path) = this.capture.take() {
                gpui::ImageSource::Resource(path.into()).evict(cx);
            }
        })
        .detach();
        // Publishing a profile-local transport only makes the manager
        // discoverable. It does not enable control or choose a target.
        match std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| this.controller.export_mcp(&exe))
        {
            Ok((server, _)) => this.server = Some(server),
            Err(error) => this.status = format!("Agent transport unavailable: {error}"),
        }
        this._tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(400))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        if this.visible && this.controller.enabled() {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        this
    }
    pub(crate) fn background_status(&self) -> String {
        if self.controller.demonstrating() {
            "Demonstration recording"
        } else if self.controller.recording() {
            "Actions recording"
        } else if self.busy {
            "Action running"
        } else if self.controller.enabled() {
            "Control enabled"
        } else {
            "Ready"
        }
        .into()
    }
    pub(crate) fn set_visible(&mut self, visible: bool, _cx: &mut Context<Self>) {
        self.visible = visible;
    }
    pub(crate) fn emergency_stop(&mut self, cx: &mut Context<Self>) {
        self.controller.stop();
        self.generation += 1;
        self.busy = false;
        self.clear_target_input(cx);
        self.status = "Stopped. All control grants were revoked.".into();
        cx.notify();
    }
    fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        if self.controller.recording() {
            self.finish_recording(cx);
        }
        let index = |tab| match tab {
            Tab::Desktop => 0.,
            Tab::Ios => 1.,
            Tab::Android => 2.,
            Tab::Workflows => 3.,
        };
        self.tab_slide = (!cx.reduce_motion()).then(|| {
            self.tab_slide.as_ref().map_or_else(
                || PaneSlide::new(index(self.tab), index(tab), 220.),
                |slide| slide.retarget(index(tab), std::time::Instant::now()),
            )
        });
        self.body_reveal = (!cx.reduce_motion()).then(PaneReveal::default);
        self.tab = tab;
        self.selected_device = None;
        self.devices = json!({});
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        if self.controller.owner().as_deref() == Some("local") {
            self.refresh(cx);
        }
        cx.notify();
    }
    fn toggle_permissions(&mut self, cx: &mut Context<Self>) {
        self.permissions_open = !self.permissions_open;
        let to = if self.permissions_open { 1. } else { 0. };
        self.permissions_slide = (!cx.reduce_motion()).then(|| {
            self.permissions_slide.as_ref().map_or_else(
                || PaneSlide::new(1. - to, to, 126.),
                |slide| slide.retarget(to, std::time::Instant::now()),
            )
        });
        cx.notify();
    }
    fn grant(&mut self, owner: &str, cx: &mut Context<Self>) {
        let result = if owner == "agent" {
            let target = match self.tab {
                Tab::Desktop => {
                    self.selected_window
                        .as_ref()
                        .map(|w| service::GrantTarget::Application {
                            pid: w.pid,
                            app: w.app.clone(),
                        })
                }
                Tab::Ios => self
                    .selected_device
                    .as_ref()
                    .map(|udid| service::GrantTarget::Simulator { udid: udid.clone() }),
                Tab::Android => {
                    self.selected_device
                        .as_ref()
                        .map(|serial| service::GrantTarget::Android {
                            serial: serial.clone(),
                        })
                }
                Tab::Workflows => None,
            };
            target.ok_or_else(||"Enable Manual control, select the application or device to allow, then enable Agent control.".to_owned()).and_then(|target|self.controller.grant_target(owner,target))
        } else {
            self.controller.grant(owner)
        };
        match result {
            Ok(()) => {
                self.generation += 1;
                self.busy = false;
                self.clear_target_input(cx);
                self.status = format!(
                    "{} control enabled. Stop revokes access immediately.",
                    if owner == "local" { "Manual" } else { "Agent" }
                );
                if owner == "local" {
                    self.refresh(cx);
                }
            }
            Err(e) => self.status = e,
        }
        cx.notify();
    }
    fn grant_desktop(&mut self, cx: &mut Context<Self>) -> bool {
        let granted = match self
            .controller
            .grant_target("agent", service::GrantTarget::Desktop)
        {
            Ok(()) => {
                self.generation += 1;
                self.busy = false;
                self.clear_target_input(cx);
                self.status = "Full computer control enabled across desktop apps. Stop revokes access immediately.".into();
                true
            }
            Err(error) => {
                self.status = error;
                false
            }
        };
        cx.notify();
        granted
    }
    fn answer_request(&self, id: &str, approved: bool, message: &str) {
        let _ = monocode_core::access_request::respond(&self.data_root, id, approved, message);
    }
    /// The user approved an agent's request. `target` is an application name,
    /// or `full` for every desktop app. Application grants list the windows
    /// first, so the answer is sent once a matching window is granted.
    pub(crate) fn approve_agent_request(
        &mut self,
        id: String,
        target: String,
        cx: &mut Context<Self>,
    ) {
        let wanted = target.trim().to_lowercase();
        if matches!(wanted.as_str(), "" | "full" | "desktop" | "all") {
            let granted = self.grant_desktop(cx);
            let message = if granted {
                "Full computer control granted until the user presses Stop".to_owned()
            } else {
                self.status.clone()
            };
            self.answer_request(&id, granted, &message);
            return;
        }
        self.tab = Tab::Desktop;
        if self.controller.owner().as_deref() != Some("local") {
            self.grant("local", cx);
        }
        self.agent_request = Some((id.clone(), wanted));
        self.refresh(cx);
        if !self.busy {
            // The window list could not start, so no grant can follow.
            if let Some((id, _)) = self.agent_request.take() {
                let message = self.status.clone();
                self.answer_request(&id, false, &message);
            }
        }
    }
    /// With the window list loaded, grant the first window of the wanted app.
    fn finish_agent_request(&mut self, cx: &mut Context<Self>) {
        let Some((id, wanted)) = self.agent_request.take() else {
            return;
        };
        let found = self
            .windows
            .iter()
            .find(|window| window.app.to_lowercase().contains(&wanted))
            .cloned();
        let Some(window) = found else {
            self.status = format!("No open window matches \"{wanted}\".");
            let message =
                format!("No open window matches \"{wanted}\". Ask the user to open the app first.");
            self.answer_request(&id, false, &message);
            return;
        };
        let app = window.app.clone();
        self.selected_window = Some(window);
        self.grant("agent", cx);
        let granted = self.controller.owner().as_deref() == Some("agent");
        let message = if granted {
            format!("Control granted for {app} until the user presses Stop")
        } else {
            self.status.clone()
        };
        self.answer_request(&id, granted, &message);
    }
    fn finish_recording(&mut self, cx: &mut Context<Self>) {
        if let Some(workflow) = self.controller.finish_recording() {
            self.status = match self.controller.save_workflow(&workflow) {
                Ok(path) => format!("Recording saved: {}", path.display()),
                Err(e) => e,
            };
            self.workflows = self.controller.workflows();
        }
        cx.notify();
    }
    fn record_demonstration(&mut self, cx: &mut Context<Self>) {
        if self.controller.recording() {
            self.finish_recording(cx);
            return;
        }
        let Some(window) = self.selected_window.clone() else {
            self.status = "Select the external application window to demonstrate first.".into();
            cx.notify();
            return;
        };
        self.status = match self.controller.record_demonstration(window.clone()) {
            Ok(()) => format!(
                "Recording {} only. Switch to its selected window and demonstrate. Other apps are ignored; secure or unverified keyboard entry becomes a manual step. Finish recording here or use Emergency Stop.",
                window.app
            ),
            Err(error) => error,
        };
        self.permissions = service::permissions();
        cx.notify();
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.permissions = service::permissions();
        let action = match self.tab {
            Tab::Desktop => Action::Windows,
            Tab::Ios => Action::SimulatorList,
            Tab::Android => Action::AndroidList,
            Tab::Workflows => {
                self.workflows = self.controller.workflows();
                cx.notify();
                return;
            }
        };
        self.run(action, cx);
    }
    fn run(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.controller.owner().as_deref() != Some("local") {
            self.status="Enable Manual control to operate these controls. Agent control has a separate owner.".into();
            cx.notify();
            return;
        }
        self.busy = true;
        self.generation += 1;
        let generation = self.generation;
        let controller = self.controller.clone();
        let kind = action.clone();
        let work = cx
            .background_executor()
            .spawn(async move { controller.execute("local", action) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_action(generation, kind, result, cx)
            });
        })
        .detach();
        cx.notify();
    }
    fn finish_action(
        &mut self,
        generation: u64,
        kind: Action,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        if self.generation != generation {
            return;
        }
        self.busy = false;
        match result {
            Ok(value) => {
                if let Some(text) = value
                    .get("xml")
                    .or_else(|| value.get("logs"))
                    .and_then(Value::as_str)
                {
                    self.inspection = Some(text.chars().take(128 * 1024).collect());
                }
                if let Some(tree) = value.get("tree") {
                    self.inspection = Some(
                        serde_json::to_string_pretty(tree)
                            .unwrap_or_default()
                            .chars()
                            .take(64 * 1024)
                            .collect(),
                    );
                }
                if let Some(path) = value["path"].as_str() {
                    let next = PathBuf::from(path);
                    if self.capture.as_ref() != Some(&next)
                        && let Some(old) = self.capture.replace(next)
                    {
                        gpui::ImageSource::Resource(old.into()).evict(cx);
                    }
                }
                match kind {
                    Action::Windows => {
                        self.windows = service::picker_windows(
                            serde_json::from_value(value).unwrap_or_default(),
                        );
                        self.status = format!("{} available windows", self.windows.len());
                        self.finish_agent_request(cx);
                    }
                    Action::Inspect { .. } => {
                        self.nodes =
                            serde_json::from_value(value["nodes"].clone()).unwrap_or_default();
                        self.selected_node = None;
                        self.status = format!(
                            "{} accessibility elements{}",
                            self.nodes.len(),
                            if value["truncated"] == true {
                                " · limited snapshot; inspect a simpler window for more detail"
                            } else {
                                ""
                            }
                        );
                    }
                    Action::SimulatorList | Action::AndroidList => {
                        self.devices = value;
                        self.status = "Select an available device.".into();
                    }
                    _ => {
                        self.status = value
                            .get("output")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                            .map(str::to_owned)
                            .unwrap_or_else(|| "Action complete".into())
                    }
                }
            }
            Err(error) => {
                if let Some((id, _)) = self.agent_request.take() {
                    self.answer_request(&id, false, &error);
                }
                self.status = error;
            }
        }
        cx.notify();
    }
    fn clear_target_input(&mut self, cx: &mut Context<Self>) {
        self.windows.clear();
        self.windows_open = false;
        self.desktop_commands = false;
        self.selected_window = None;
        self.selected_device = None;
        self.devices = json!({});
        if let Some(path) = self.capture.take() {
            gpui::ImageSource::Resource(path.into()).evict(cx);
        }
        self.nodes.clear();
        self.inspection = None;
        self.selected_node = None;
        self.secret = false;
        self.text.update(cx, |input, cx| {
            input.set_secret(false);
            input.set_text(String::new(), cx);
        });
    }
    fn select_node(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(node) = self.nodes.iter().find(|n| n.id == id) {
            self.secret = node.secure;
            self.text.update(cx, |input, cx| {
                input.set_secret(self.secret);
                input.set_text(String::new(), cx);
            });
            if let Some([x, y, w, h]) = node.bounds {
                for (input, n) in [
                    (&self.x, x),
                    (&self.y, y),
                    (&self.width, w),
                    (&self.height, h),
                ] {
                    input.update(cx, |input, cx| input.set_text(format!("{n:.0}"), cx));
                }
            }
            self.selected_node = Some(id);
        }
        cx.notify();
    }
    fn send_text(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.controller.owner().as_deref() != Some("local") {
            self.status =
                "Wait for the current action and enable Manual control before sending text.".into();
            cx.notify();
            return;
        }
        let text = self.text.read(cx).content.to_string();
        if text.is_empty() {
            return;
        }
        let action = if self.tab == Tab::Desktop {
            self.selected_node.clone().map(|node| Action::SetText {
                node,
                text,
                secret: self.secret,
            })
        } else if self.tab == Tab::Ios {
            self.selected_device
                .clone()
                .map(|device| Action::Simulator {
                    device,
                    command: SimulatorCommand::Text {
                        text,
                        secret: self.secret,
                    },
                })
        } else if self.tab == Tab::Android {
            self.selected_device.clone().map(|serial| Action::Android {
                serial,
                command: AndroidCommand::Text {
                    text,
                    secret: self.secret,
                },
            })
        } else {
            None
        };
        if let Some(action) = action {
            self.text
                .update(cx, |input, cx| input.set_text(String::new(), cx));
            self.run(action, cx);
        }
    }
    fn device_command(
        &mut self,
        ios: Option<SimulatorCommand>,
        android: Option<AndroidCommand>,
        cx: &mut Context<Self>,
    ) {
        let Some(device) = self.selected_device.clone() else {
            self.status = "Select a device first.".into();
            cx.notify();
            return;
        };
        let action = match self.tab {
            Tab::Ios => ios.map(|command| Action::Simulator { device, command }),
            Tab::Android => android.map(|command| Action::Android {
                serial: device,
                command,
            }),
            _ => None,
        };
        if let Some(action) = action {
            self.run(action, cx);
        }
    }
    fn export(&mut self, cx: &mut Context<Self>) {
        let result = std::env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| self.controller.export_mcp(&exe));
        match result {
            Ok((server, config)) => {
                self.server = Some(server);
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                    serde_json::to_string_pretty(&config).unwrap_or_default(),
                ));
                self.status="MCP configuration copied. Add it to your agent, then enable Agent control here. The endpoint closes with this manager.".into();
            }
            Err(e) => self.status = e,
        }
        cx.notify();
    }
    fn key(&mut self, key: &str, cx: &mut Context<Self>) {
        match self.tab {
            Tab::Desktop => {
                if let Some(w) = &self.selected_window {
                    self.run(
                        Action::Key {
                            pid: w.pid,
                            key: key.into(),
                            modifiers: vec![],
                        },
                        cx,
                    );
                }
            }
            Tab::Android => {
                let code = match key {
                    "return" => 66,
                    "escape" => 4,
                    "home" => 3,
                    _ => return,
                };
                self.device_command(None, Some(AndroidCommand::Key { code }), cx);
            }
            _ => {}
        }
    }
    fn replay(&mut self, workflow: Workflow, cx: &mut Context<Self>) {
        if self.busy || self.controller.owner().as_deref() != Some("local") {
            self.status = "Enable Manual control before replay.".into();
            cx.notify();
            return;
        }
        self.busy = true;
        self.generation += 1;
        let generation = self.generation;
        let controller = self.controller.clone();
        let work = cx
            .background_executor()
            .spawn(async move { controller.replay("local", &workflow) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.busy = false;
                this.status = match result {
                    Ok(v) => format!("Replayed {} actions", v["completed"]),
                    Err(e) => e,
                };
                cx.notify();
            });
        })
        .detach();
    }
}
struct ControlTooltip(SharedString);
impl gpui::Render for ControlTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(background_base())
            .border_1()
            .border_color(content(0.12))
            .text_size(px(12.))
            .text_color(content(0.85))
            .child(self.0.clone())
    }
}
fn icon_button(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
) -> gpui::Stateful<gpui::Div> {
    crate::theme::icon_button(id, label, glyph)
        .tab_index(0)
        .focus_visible(|d| d.bg(accent_color().opacity(0.17)))
        .active(|d| d.bg(content(0.12)))
        .tooltip(move |_, cx| cx.new(|_| ControlTooltip(label.into())).into())
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    let label = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(|d| d.border_color(accent_color()))
        .h(px(30.))
        .max_w_full()
        .px_2()
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(content(0.08))
        .bg(content(0.03))
        .text_size(px(12.))
        .text_color(content(0.8))
        .hover(|d| {
            d.bg(content(0.08))
                .border_color(content(0.1))
                .text_color(content(1.))
        })
        .active(|d| d.bg(content(0.12)).text_color(content(1.)))
        .child(div().min_w_0().truncate().child(label))
}
fn computer_section_title(label: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(13.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(content(0.92))
        .child(label.into())
}

fn computer_hint(text: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(content(0.68))
        .child(text.into())
}

fn computer_panel() -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .gap_3()
        .p_3()
        .rounded_lg()
        .border_1()
        .border_color(content(0.1))
        .bg(content(0.025))
}

fn computer_action_row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap_2()
}

impl ComputerUse {
    /// External desktop-control drivers (Ghostex parity): cua-driver,
    /// SpaceO hidden screen, OpenCode Browse — detection status plus
    /// copyable official installers and guidance-skill installation.
    fn desktop_tools_panel(&self, cx: &mut Context<Self>) -> gpui::Div {
        let tools = monocode_core::desktop_tools::detect();
        let perms = &self.permissions;
        let perm_note = |label: &str, granted: bool| {
            format!(
                "{label}: {}",
                if granted {
                    "granted"
                } else {
                    "missing (System Settings > Privacy & Security)"
                }
            )
        };
        let mut panel = computer_panel()
            .debug_selector(|| "computer-desktop-tools".into())
            .child(computer_section_title("Desktop control tools"))
            .child(computer_hint(
                "Optional external drivers agents can use alongside MonoCode's built-in browser and computer use. Built-in embedded browser needs no setup.",
            ));
        let row = |panel: gpui::Div,
                   name: &str,
                   status: String,
                   note: String,
                   install: Option<&'static str>|
         -> gpui::Div {
            let mut row = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(content(0.92))
                            .child(name.to_string()),
                    )
                    .child(computer_hint(status))
                    .child(computer_hint(note)),
            );
            if let Some(command) = install {
                row = row.child(
                    button(
                        format!("computer-tool-install-{name}"),
                        "Copy install command",
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.to_string()));
                    })),
                );
            }
            row
        };
        panel = row(
            panel,
            "Fast Computer Use (cua-driver)",
            match &tools.cua_driver {
                Some(path) => format!("Installed: {}", path.display()),
                None => "Not installed".to_string(),
            },
            format!(
                "{} · {}",
                perm_note("Accessibility", perms.accessibility),
                perm_note("Screen Recording", perms.screen_recording)
            ),
            Some(monocode_core::desktop_tools::CUA_INSTALL_COMMAND),
        );
        if let Some(cua_path) = &tools.cua_driver {
            let cua_path = cua_path.clone();
            panel = panel.child(
                button(
                    "computer-cua-register",
                    "Register Cua as MCP backend (Codex + Claude)",
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    #[allow(deprecated)]
                    let home = std::env::home_dir().unwrap_or_default();
                    let outcomes = monocode_core::desktop_tools::register_cua_mcp(&home, &cua_path);
                    this.skills_status = Some(outcomes.join("; "));
                    cx.notify();
                })),
            );
            panel = panel.child(
                button("computer-cua-unregister", "Unregister Cua MCP").on_click(cx.listener(
                    |this, _, _, cx| {
                        #[allow(deprecated)]
                        let home = std::env::home_dir().unwrap_or_default();
                        let outcomes = monocode_core::desktop_tools::unregister_cua_mcp(&home);
                        this.skills_status = Some(outcomes.join("; "));
                        cx.notify();
                    },
                )),
            );
        }
        {
            let backend = self.controller.backend();
            let cua_installed = tools.cua_driver.is_some();
            panel = panel.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(12.))
                    .py(px(4.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(content(0.5))
                            .child("Backend:"),
                    )
                    .child(
                        crate::theme::chip_button(
                            "computer-backend-native",
                            None,
                            "Native AX",
                            if backend == monocode_core::cua_backend::CuBackend::Native {
                                crate::theme::Chip::Primary
                            } else {
                                crate::theme::Chip::Quiet
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller
                                .set_backend(monocode_core::cua_backend::CuBackend::Native);
                            cx.notify();
                        })),
                    )
                    .child(
                        crate::theme::chip_button(
                            "computer-backend-cua",
                            None,
                            "Cua driver",
                            if backend == monocode_core::cua_backend::CuBackend::Cua {
                                crate::theme::Chip::Primary
                            } else {
                                crate::theme::Chip::Quiet
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.controller
                                .set_backend(monocode_core::cua_backend::CuBackend::Cua);
                            cx.notify();
                        })),
                    )
                    .when(cua_installed, |row| {
                        row.child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child(
                                    "Embedded Cua runs inside MonoCode's permission chain — no separate grant needed (verified live). If actions ever fall back to Native, run `cua-driver doctor`.",
                                ),
                        )
                    })
                    .when(!cua_installed, |row| {
                        row.child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.45))
                                .child("Cua actions fall back to Native until installed"),
                        )
                    }),
            );
            if !cua_installed {
                panel = panel.child(
                    crate::theme::chip_button(
                        "computer-cua-install",
                        None,
                        "Install cua-driver (official installer)",
                        crate::theme::Chip::Quiet,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.skills_status =
                            Some("Installing cua-driver in the background… reopen this panel in a minute.".into());
                        cx.background_executor()
                            .spawn(async move {
                                let _ = std::process::Command::new("/bin/sh")
                                    .args(["-c", monocode_core::desktop_tools::CUA_INSTALL_COMMAND])
                                    .stdin(std::process::Stdio::null())
                                    .stdout(std::process::Stdio::null())
                                    .stderr(std::process::Stdio::null())
                                    .status();
                            })
                            .detach();
                        cx.notify();
                    })),
                );
            }
        }
        panel = row(
            panel,
            "SpaceO hidden screen",
            match &tools.spaceo {
                Some(path) => format!(
                    "Installed: {}{}",
                    path.display(),
                    if tools.spaceo_daemon_installed {
                        " (daemon installed)"
                    } else {
                        " (daemon not installed)"
                    }
                ),
                None => "Not installed (Apple Silicon, macOS 14+)".to_string(),
            },
            "Runs Mac apps on hidden virtual displays so your screen stays untouched.".to_string(),
            Some(monocode_core::desktop_tools::SPACEO_INSTALL_COMMAND),
        );
        panel = row(
            panel,
            "OpenCode Browse (your Chrome)",
            match &tools.opencode_browse {
                Some(path) => format!("Installed: {}", path.display()),
                None => {
                    "Not detected — MonoCode's embedded browser works without setup".to_string()
                }
            },
            "Drives your real signed-in Chrome in background tabs via its extension.".to_string(),
            None,
        );
        let capture_on = monocode_core::capture::load_settings(&self.data_root).enabled;
        panel = panel.child(
            button(
                "computer-floating-capture-toggle",
                if capture_on {
                    "Floating Capture: ON (button shows over your apps)"
                } else {
                    "Floating Capture: OFF — turn on"
                },
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let root = monocode_core::mesh::resolve_root(&this.data_root);
                let mut settings = monocode_core::capture::load_settings(&root);
                settings.enabled = !settings.enabled;
                let _ = monocode_core::capture::save_settings(&root, &settings);
                this.skills_status = Some(if settings.enabled {
                    "Floating Capture on — the button appears over your apps within seconds".into()
                } else {
                    "Floating Capture off".into()
                });
                cx.notify();
            })),
        );
        panel = panel.child(
            button("computer-install-skills", "Install guidance skills").on_click(cx.listener(
                |this, _, _, cx| {
                    #[allow(deprecated)]
                    let home = std::env::home_dir().unwrap_or_default();
                    this.skills_status =
                        Some(match monocode_core::desktop_tools::install_skills(&home) {
                            Ok(written) => {
                                format!("Installed {} guidance skill files", written.len())
                            }
                            Err(error) => format!("Skill install failed: {error}"),
                        });
                    cx.notify();
                },
            )),
        );
        if let Some(status) = &self.skills_status {
            panel = panel.child(computer_hint(status.clone()));
        }
        panel
    }

    fn access_panel(&self, enabled: bool, cx: &mut Context<Self>) -> gpui::Div {
        let is_desktop = self.tab == Tab::Desktop;
        let (title, hint) = if enabled {
            (
                "Agent control is active",
                "Use Stop to revoke access, or switch to Manual control.",
            )
        } else if is_desktop {
            (
                "Choose an application",
                "Enable Manual control to see application windows. Select a window to inspect it or give the agent access to that app.",
            )
        } else {
            (
                "Choose a device",
                "Enable Manual control to find devices. Select a device to operate it or give the agent access.",
            )
        };
        computer_panel()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(36.))
                            .flex_shrink_0()
                            .rounded_lg()
                            .bg(accent_color().opacity(0.12))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                icon(if enabled { "shield" } else { "cursor-magic" }, 18.)
                                    .text_color(accent_color()),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(17.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    ),
            )
            .child(computer_hint(hint).max_w(px(490.)))
            .child(
                computer_action_row().child(
                    chip_button(
                        "computer-grant-local",
                        Some("cursor-magic"),
                        "Enable Manual Control",
                        Chip::Primary,
                    )
                    .h(px(32.))
                    .on_click(cx.listener(|this, _, _, cx| this.grant("local", cx))),
                ),
            )
            .when(is_desktop && !enabled, |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .pt_3()
                        .border_t_1()
                        .border_color(content(0.09))
                        .child(
                            computer_hint("For an agent task across multiple apps")
                                .flex_1()
                                .min_w(px(150.)),
                        )
                        .child(self.full_computer_button(cx)),
                )
            })
    }

    fn full_computer_button(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        button("computer-grant-desktop", "Allow All Desktop Apps")
            .aria_label("Give the agent control of all desktop apps")
            .debug_selector(|| "computer-grant-desktop".into())
            .on_click(cx.listener(|this, _, _, cx| {
                this.grant_desktop(cx);
            }))
    }

    fn desktop_workspace(&self, width: f32, cx: &mut Context<Self>) -> gpui::Div {
        let wide = width >= 720.;
        let show_windows = wide || self.selected_window.is_none() || self.windows_open;
        let mut windows = computer_panel()
            .debug_selector(|| "computer-window-picker".into())
            .when(wide && self.selected_window.is_some(), |d| {
                d.w(px(228.)).flex_shrink_0()
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(computer_section_title("Windows").flex_1())
                    .child(computer_hint(self.windows.len().to_string()))
                    .when(!wide && self.selected_window.is_some(), |d| {
                        d.child(
                            icon_button(
                                "computer-toggle-windows",
                                if show_windows {
                                    "chevron-up"
                                } else {
                                    "chevron-down"
                                },
                                if show_windows {
                                    "Hide windows"
                                } else {
                                    "Choose another window"
                                },
                            )
                            .aria_expanded(show_windows)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.windows_open = !this.windows_open;
                                cx.notify();
                            })),
                        )
                    }),
            );
        if show_windows {
            let mut list = div()
                .id("computer-windows-scroll")
                .min_h_0()
                .max_h(px(if wide { 420. } else { 240. }))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_1();
            for window in self.windows.iter().take(150) {
                let selected = self
                    .selected_window
                    .as_ref()
                    .is_some_and(|current| current.id == window.id);
                let target = window.clone();
                list = list.child(
                    div()
                        .id(("computer-window", window.id as usize))
                        .role(Role::Button)
                        .aria_selected(selected)
                        .aria_label(format!("{} — {}", window.app, window.title))
                        .cursor_pointer()
                        .flex()
                        .min_w_0()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_2()
                        .rounded_md()
                        .bg(content(if selected { 0.09 } else { 0. }))
                        .hover(|d| d.bg(content(0.12)))
                        .child(icon("app-window", 15.).text_color(content(0.7)))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(content(0.94))
                                        .child(window.app.clone()),
                                )
                                .when(!window.title.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(content(0.64))
                                            .child(window.title.clone()),
                                    )
                                }),
                        )
                        .when(selected, |d| {
                            d.child(icon("check", 13.).text_color(accent_color()))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.inspect_window(target.clone(), cx)
                        })),
                );
            }
            windows = windows.child(if self.windows.is_empty() {
                computer_hint(if self.busy {
                    "Looking for windows…"
                } else {
                    "No windows found. Refresh to check again."
                })
            } else {
                div().child(list)
            });
        }
        div()
            .flex()
            .gap_3()
            .items_start()
            .when(!wide || self.selected_window.is_none(), |d| d.flex_col())
            .child(windows.when(!wide || self.selected_window.is_none(), |d| d.w_full()))
            .children(
                self.selected_window
                    .as_ref()
                    .map(|window| self.desktop_inspector(window, cx)),
            )
    }

    fn inspect_window(&mut self, window: WindowInfo, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if self.controller.recording() {
            self.finish_recording(cx);
        }
        if self
            .selected_window
            .as_ref()
            .is_none_or(|current| current.id != window.id)
        {
            self.nodes.clear();
            self.selected_node = None;
            self.inspection = None;
            self.secret = false;
            self.text.update(cx, |input, cx| {
                input.set_secret(false);
                input.set_text(String::new(), cx);
            });
            if let Some(path) = self.capture.take() {
                gpui::ImageSource::Resource(path.into()).evict(cx);
            }
        }
        let pid = window.pid;
        self.selected_window = Some(window);
        self.windows_open = false;
        self.run(Action::Inspect { pid }, cx);
    }

    fn desktop_inspector(&self, window: &WindowInfo, cx: &mut Context<Self>) -> gpui::Div {
        let id = window.id;
        let pid = window.pid;
        let mut tree = div()
            .id("computer-nodes")
            .min_h_0()
            .max_h(px(280.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(1.))
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(content(0.09));
        for node in &self.nodes {
            let id = node.id.clone();
            let selected = self.selected_node.as_deref() == Some(&node.id);
            let label = if node.label.is_empty() {
                node.role.as_str()
            } else {
                node.label.as_str()
            };
            tree = tree.child(
                div()
                    .id(SharedString::from(format!("node-{}", node.id)))
                    .role(Role::Button)
                    .aria_label(format!("{label}, {}", node.role))
                    .aria_selected(selected)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_h(px(27.))
                    .min_w_0()
                    .pl(px(8. + node.depth.min(6) as f32 * 8.))
                    .pr_2()
                    .rounded_md()
                    .text_size(px(12.))
                    .bg(content(if selected { 0.1 } else { 0. }))
                    .hover(|d| d.bg(content(0.085)))
                    .child(div().min_w_0().flex_1().truncate().child(label.to_owned()))
                    .when(!node.label.is_empty(), |d| {
                        d.child(computer_hint(node.role.clone()).max_w(px(94.)).truncate())
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.select_node(id.clone(), cx))),
            );
        }

        computer_panel()
            .debug_selector(|| "computer-desktop-inspector".into())
            .flex_1()
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .gap(px(3.))
                    .child(computer_section_title(window.app.clone()).text_size(px(16.)))
                    .when(!window.title.is_empty(), |d| {
                        d.child(computer_hint(window.title.clone()).truncate())
                    }),
            )
            .child(
                computer_action_row()
                    .child(button("computer-inspect", "Inspect").on_click(
                        cx.listener(move |this, _, _, cx| this.run(Action::Inspect { pid }, cx)),
                    ))
                    .child(
                        button("computer-screenshot", "Capture Window").on_click(cx.listener(
                            move |this, _, _, cx| this.run(Action::Screenshot { window: id }, cx),
                        )),
                    )
                    .child(
                        chip_button(
                            "computer-grant-agent",
                            Some("bot"),
                            "Give Agent Control",
                            Chip::Quiet,
                        )
                        .h(px(30.))
                        .on_click(cx.listener(|this, _, _, cx| this.grant("agent", cx))),
                    ),
            )
            .children(self.capture_panel())
            .child(
                div()
                    .pt_1()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(computer_section_title("Accessibility"))
                    .child(if self.nodes.is_empty() {
                        computer_hint(if self.busy {
                            "Inspecting window…"
                        } else {
                            "No accessibility elements reported."
                        })
                    } else {
                        div().child(tree)
                    }),
            )
            .when_some(self.selected_node.clone(), |d, node| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            computer_action_row()
                                .child(button("computer-press", "Press Element").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.run(Action::Press { node: node.clone() }, cx);
                                    }),
                                ))
                                .child(
                                    button(
                                        "computer-secure-text",
                                        if self.secret {
                                            "Secure Text On"
                                        } else {
                                            "Secure Text"
                                        },
                                    )
                                    .aria_selected(self.secret)
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.secret = !this.secret;
                                            this.text.update(cx, |input, _| {
                                                input.set_secret(this.secret)
                                            });
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                        .child(
                            computer_action_row()
                                .child(div().flex_1().min_w(px(135.)).child(self.text.clone()))
                                .child(
                                    button("computer-send-text", "Set Text")
                                        .on_click(cx.listener(|this, _, _, cx| this.send_text(cx))),
                                ),
                        ),
                )
            })
            .child(
                div().pt_2().border_t_1().border_color(content(0.08)).child(
                    chip_button(
                        "computer-window-commands",
                        Some(if self.desktop_commands {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        }),
                        "Window Commands",
                        Chip::Quiet,
                    )
                    .h(px(28.))
                    .aria_expanded(self.desktop_commands)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.desktop_commands = !this.desktop_commands;
                        cx.notify();
                    })),
                ),
            )
            .when(self.desktop_commands, |d| {
                d.child(self.desktop_window_commands(pid, cx))
            })
    }

    fn desktop_window_commands(&self, pid: i32, cx: &mut Context<Self>) -> gpui::Div {
        let fields = [
            ("X", self.x.clone()),
            ("Y", self.y.clone()),
            ("Width", self.width.clone()),
            ("Height", self.height.clone()),
        ];
        let window_node = self.selected_node.as_ref();
        let mut keys = computer_action_row();
        for (key, label) in [
            ("return", "Return"),
            ("escape", "Esc"),
            ("tab", "Tab"),
            ("up", "↑"),
            ("down", "↓"),
        ] {
            keys = keys.child(
                button(label, label).on_click(cx.listener(move |this, _, _, cx| this.key(key, cx))),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .child(
                computer_action_row().children(
                    fields
                        .into_iter()
                        .take(if window_node.is_some() { 4 } else { 2 })
                        .map(|(label, field)| {
                            div()
                                .w(px(72.))
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(computer_hint(label))
                                .child(field)
                        }),
                ),
            )
            .child(
                computer_action_row()
                    .child(
                        button("desktop-click", "Click at X, Y").on_click(cx.listener(
                            move |this, _, _, cx| {
                                if let (Ok(x), Ok(y)) = (
                                    this.x.read(cx).content.parse(),
                                    this.y.read(cx).content.parse(),
                                ) {
                                    this.run(Action::Click { pid, x, y }, cx);
                                } else {
                                    this.status =
                                        "Enter numeric screen coordinates inside the selected app."
                                            .into();
                                    cx.notify();
                                }
                            },
                        )),
                    )
                    .when_some(window_node.cloned(), |d, node| {
                        d.child(
                            button("computer-window-geometry", "Move / Resize").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let values = [&this.x, &this.y, &this.width, &this.height]
                                        .map(|input| input.read(cx).content.parse::<f64>());
                                    if let [Ok(x), Ok(y), Ok(width), Ok(height)] = values {
                                        this.run(
                                            Action::MoveWindow {
                                                node: node.clone(),
                                                x,
                                                y,
                                                width,
                                                height,
                                            },
                                            cx,
                                        );
                                    } else {
                                        this.status =
                                            "Enter numeric window coordinates and dimensions."
                                                .into();
                                        cx.notify();
                                    }
                                }),
                            ),
                        )
                    })
                    .child(
                        button("desktop-scroll-up", "Scroll Up").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.run(Action::Scroll { pid, lines: 5 }, cx);
                            },
                        )),
                    )
                    .child(
                        button("desktop-scroll-down", "Scroll Down").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.run(Action::Scroll { pid, lines: -5 }, cx);
                            },
                        )),
                    ),
            )
            .child(keys)
    }

    fn capture_panel(&self) -> Option<gpui::Div> {
        let path = self.capture.clone()?;
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .min_w_0()
                .child(
                    img(path.clone())
                        .w_full()
                        .max_h(px(360.))
                        .rounded_md()
                        .object_fit(gpui::ObjectFit::Contain),
                )
                .child(
                    button("computer-open-capture", "Show Screenshot in Finder")
                        .self_start()
                        .on_click(move |_, _, cx| cx.reveal_path(&path)),
                ),
        )
    }
}

impl gpui::Render for ComputerUse {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if cx.reduce_motion() {
            self.tab_slide = None;
            self.permissions_slide = None;
            self.body_reveal = None;
        }
        let now = std::time::Instant::now();
        let mut tab_position = match self.tab {
            Tab::Desktop => 0.,
            Tab::Ios => 1.,
            Tab::Android => 2.,
            Tab::Workflows => 3.,
        };
        if let Some(slide) = &self.tab_slide {
            let (position, done) = slide.at(now);
            tab_position = position;
            if done || cx.reduce_motion() {
                self.tab_slide = None;
            } else {
                window.request_animation_frame();
            }
        }
        let mut permission_progress = if self.permissions_open { 1. } else { 0. };
        if let Some(slide) = &self.permissions_slide {
            let (progress, done) = slide.at(now);
            permission_progress = progress;
            if done || cx.reduce_motion() {
                self.permissions_slide = None;
            } else {
                window.request_animation_frame();
            }
        }
        let mut body_opacity = 1.;
        if let Some(reveal) = &self.body_reveal {
            let (opacity, done) = reveal.opacity(now);
            body_opacity = opacity;
            if done || cx.reduce_motion() {
                self.body_reveal = None;
            } else {
                window.request_animation_frame();
            }
        }
        let owner = self.controller.owner();
        let permitted = owner.as_deref() == Some("local");
        let missing_permissions = usize::from(!self.permissions.accessibility)
            + usize::from(!self.permissions.screen_recording)
            + usize::from(!self.permissions.input_monitoring);
        let width = self
            .bounds
            .get()
            .map_or(420., |bounds| bounds.size.width.as_f32());
        let target = match self.controller.target() {
            Some(service::GrantTarget::Desktop) => "All desktop apps".into(),
            Some(service::GrantTarget::Application { app, .. }) => app,
            Some(service::GrantTarget::Simulator { .. }) => "iOS Simulator".into(),
            Some(service::GrantTarget::Android { .. }) => "Android device".into(),
            None if permitted => "Manual control".into(),
            None => "Control off".into(),
        };
        let enabled = self.controller.enabled();
        let header = div()
            .id("computer-header")
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .flex_shrink_0()
            .child(
                div()
                    .size(px(32.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_lg()
                    .bg(content(0.06))
                    .child(icon("computer", 17.).text_color(content(0.85))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Computer Use"),
                    )
                    .child(
                        div()
                            .id("computer-control-scope")
                            .role(Role::Status)
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().size(px(6.)).flex_shrink_0().rounded_full().bg(
                                if enabled {
                                    accent_color()
                                } else {
                                    content(0.4)
                                },
                            ))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(content(0.72))
                                    .child(if owner.as_deref() == Some("agent") {
                                        format!("Agent · {target}")
                                    } else {
                                        target
                                    }),
                            ),
                    ),
            )
            .child(
                icon_button("computer-permissions", "shield-alert", "Permissions")
                    .debug_selector(|| "computer-permissions".into())
                    .aria_expanded(self.permissions_open)
                    .when(self.permissions_open, |d| d.bg(content(0.08)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_permissions(cx))),
            )
            .child(
                icon_button(
                    "computer-export",
                    "mcp-server",
                    "Copy agent MCP configuration",
                )
                .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
            )
            .when(enabled, |d| {
                d.child(
                    chip_button("computer-stop", Some("stop"), "Stop", Chip::Quiet)
                        .debug_selector(|| "computer-stop".into())
                        .aria_label("Stop and revoke all control")
                        .h(px(28.))
                        .border_color(content(0.23))
                        .text_color(content(0.96))
                        .on_click(cx.listener(|this, _, _, cx| this.emergency_stop(cx))),
                )
            });
        let mut controls = div()
            .id("computer-session-actions")
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2();
        if permitted || self.controller.recording() {
            controls = controls.child(
                icon_button(
                    "computer-record",
                    if self.controller.recording() {
                        "stop"
                    } else {
                        "circle-dot"
                    },
                    if self.controller.recording() {
                        "Finish recording"
                    } else {
                        "Record manager actions"
                    },
                )
                .when(self.controller.recording(), |d| {
                    d.bg(content(0.1)).text_color(accent_color())
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.controller.recording() {
                        this.finish_recording(cx);
                    } else {
                        this.status = match this.controller.record("Recorded workflow") {
                            Ok(()) => "Recording manager actions. Secure text is excluded.".into(),
                            Err(e) => e,
                        };
                        cx.notify();
                    }
                })),
            );
            if self.tab == Tab::Desktop && self.selected_window.is_some() {
                controls = controls.child(
                    icon_button(
                        "computer-record-demonstration",
                        "cursor-magic",
                        if self.controller.demonstrating() {
                            "Finish desktop demonstration"
                        } else {
                            "Record selected-window demonstration"
                        },
                    )
                    .when(self.controller.demonstrating(), |d| {
                        d.bg(content(0.1)).text_color(accent_color())
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.record_demonstration(cx))),
                );
            }
        }
        let tab_width = self
            .tab_bounds
            .get()
            .map_or(368., |b| b.size.width.as_f32())
            / 4.;
        let mut tabs = div()
            .mx_3()
            .max_w(px(560.))
            .h(px(34.))
            .flex_shrink_0()
            .relative()
            .flex()
            .rounded_md()
            .bg(content(0.035))
            .child(self.tab_bounds.layout_probe_for(cx.weak_entity()))
            .child(
                div()
                    .debug_selector(|| "computer-tab-indicator".into())
                    .absolute()
                    .left(px(tab_position * tab_width + 2.))
                    .top(px(2.))
                    .w(px((tab_width - 4.).max(0.)))
                    .h(px(30.))
                    .rounded(px(5.))
                    .bg(content(0.11)),
            );
        for (tab, label, glyph) in [
            (Tab::Desktop, "Desktop", "keyboard"),
            (Tab::Ios, "iOS", "window-restore"),
            (Tab::Android, "Android", "bot"),
            (Tab::Workflows, "Workflows", "file-script"),
        ] {
            tabs = tabs.child(
                div()
                    .id(label)
                    .role(Role::Tab)
                    .aria_label(label)
                    .aria_selected(self.tab == tab)
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .gap_1p5()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(content(if self.tab == tab { 1. } else { 0.68 }))
                    .hover(|d| d.text_color(content(1.)))
                    .active(|d| d.bg(content(0.06)))
                    .when(width >= 430., |d| d.child(icon(glyph, 13.)))
                    .child(div().min_w_0().truncate().child(label))
                    .on_click(cx.listener(move |this, _, _, cx| this.select_tab(tab, cx))),
            );
        }
        let mut permissions = div()
            .id("computer-permission-details")
            .debug_selector(|| "computer-permission-details".into())
            .rounded_md()
            .overflow_hidden()
            .bg(content(0.025))
            .flex()
            .flex_col();
        for (id, glyph, label, allowed, destination) in [
            (
                "accessibility-settings",
                "cursor-magic",
                "Accessibility",
                self.permissions.accessibility,
                "Privacy_Accessibility",
            ),
            (
                "screen-settings",
                "eye",
                "Screen recording",
                self.permissions.screen_recording,
                "Privacy_ScreenCapture",
            ),
            (
                "input-monitoring-settings",
                "keyboard",
                "Input monitoring",
                self.permissions.input_monitoring,
                "Privacy_ListenEvent",
            ),
        ] {
            permissions = permissions.child(
                div()
                    .id(id)
                    .role(Role::Button)
                    .aria_label(format!("{label} settings"))
                    .cursor_pointer()
                    .h(px(38.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .text_size(px(11.))
                    .text_color(content(0.65))
                    .hover(|d| d.bg(content(0.05)))
                    .active(|d| d.bg(content(0.09)))
                    .child(icon(glyph, 14.))
                    .child(div().flex_1().child(label))
                    .child(
                        div()
                            .text_color(if allowed { content(0.45) } else { content(0.8) })
                            .child(if allowed { "Allowed" } else { "Set up" }),
                    )
                    .child(icon(if allowed { "check" } else { "external-link" }, 12.))
                    .on_click(move |_, _, cx| {
                        cx.open_url(&format!(
                            "x-apple.systempreferences:com.apple.preference.security?{destination}"
                        ))
                    }),
            );
        }
        let mut body = div()
            .id("computer-use-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap_3()
            .px_3()
            .py_4()
            .opacity(body_opacity);
        if missing_permissions > 0 && self.tab == Tab::Desktop {
            body = body.child(
                chip_button(
                    "computer-permission-summary",
                    Some("shield-alert"),
                    format!("{missing_permissions} macOS permissions need setup"),
                    Chip::Quiet,
                )
                .self_start()
                .h(px(30.))
                .aria_expanded(self.permissions_open)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_permissions(cx))),
            );
        }
        if self.permissions_open || self.permissions_slide.is_some() {
            body = body.child(
                div()
                    .debug_selector(|| "computer-permission-reveal".into())
                    .h(px(114. * permission_progress))
                    .opacity(permission_progress)
                    .overflow_hidden()
                    .flex_shrink_0()
                    .child(permissions),
            );
        }
        if self.tab != Tab::Workflows && !permitted {
            body = body.child(self.access_panel(enabled, cx));
        }
        if self.tab == Tab::Desktop {
            body = body.child(self.desktop_tools_panel(cx));
        }
        if permitted && self.tab != Tab::Workflows {
            body = body.child(
                controls
                    .child(
                        chip_button(
                            "computer-refresh",
                            Some("refresh-cw"),
                            "Refresh",
                            Chip::Quiet,
                        )
                        .h(px(28.))
                        .aria_label("Refresh windows or devices")
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .when(self.tab == Tab::Desktop, |d| {
                        d.child(self.full_computer_button(cx))
                    }),
            );
        }
        if self.tab == Tab::Desktop {
            if permitted {
                body = body.child(self.desktop_workspace(width, cx));
            }
        } else if permitted && matches!(self.tab, Tab::Ios | Tab::Android) {
            body = body.child(computer_section_title(if self.tab == Tab::Ios {
                "Simulators"
            } else {
                "Android devices"
            }));
            let mut device_list = div().flex().flex_col().gap_1();
            let mut device_count = 0;
            if self.tab == Tab::Ios {
                if let Some(groups) = self.devices["devices"].as_object() {
                    for (runtime, devices) in groups {
                        if let Some(devices) = devices.as_array() {
                            for d in devices {
                                if let (Some(id), Some(name)) =
                                    (d["udid"].as_str(), d["name"].as_str())
                                {
                                    let id = id.to_owned();
                                    let selected = self.selected_device.as_deref() == Some(&id);
                                    device_count += 1;
                                    device_list = device_list.child(
                                        button(
                                            SharedString::from(format!("ios-{id}")),
                                            format!(
                                                "{name} · {} · {runtime}",
                                                d["state"].as_str().unwrap_or("unknown")
                                            ),
                                        )
                                        .when(selected, |d| d.bg(content(0.1)))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.selected_device = Some(id.clone());
                                                cx.notify();
                                            }),
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
            } else if let Some(devices) = self.devices["devices"].as_array() {
                for d in devices {
                    if let Some(serial) = d["serial"].as_str() {
                        let serial = serial.to_owned();
                        let selected = self.selected_device.as_deref() == Some(&serial);
                        device_count += 1;
                        device_list = device_list.child(
                            button(
                                SharedString::from(format!("android-{serial}")),
                                format!(
                                    "{serial} · {} · {}",
                                    d["state"].as_str().unwrap_or("unknown"),
                                    d["description"].as_str().unwrap_or_default()
                                ),
                            )
                            .when(selected, |d| d.bg(content(0.1)))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.selected_device = Some(serial.clone());
                                    cx.notify();
                                },
                            )),
                        );
                    }
                }
            }
            body = body.child(if device_count == 0 {
                computer_panel().child(computer_hint(if self.busy {
                    "Looking for devices…"
                } else {
                    "No devices found. Refresh to check again."
                }))
            } else {
                device_list
            });
            if self.selected_device.is_some() {
                let mut actions = computer_action_row().child(
                    chip_button(
                        "computer-grant-agent",
                        Some("bot"),
                        "Give Agent Control",
                        Chip::Quiet,
                    )
                    .h(px(30.))
                    .on_click(cx.listener(|this, _, _, cx| this.grant("agent", cx))),
                );
                if self.tab == Tab::Ios {
                    actions = actions
                        .child(button("sim-boot", "Boot").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.device_command(Some(SimulatorCommand::Boot), None, cx)
                            },
                        )))
                        .child(button("sim-shutdown", "Shut down").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.device_command(Some(SimulatorCommand::Shutdown), None, cx)
                            },
                        )));
                }
                actions = actions.child(button("device-screenshot", "Capture screen").on_click(
                    cx.listener(|this, _, _, cx| {
                        this.device_command(
                            Some(SimulatorCommand::Screenshot),
                            Some(AndroidCommand::Screenshot),
                            cx,
                        )
                    }),
                ));
                if self.tab == Tab::Android {
                    actions = actions.child(button("android-tree", "Inspect UI tree").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.device_command(None, Some(AndroidCommand::Tree), cx)
                        }),
                    ));
                }
                if self.tab == Tab::Android {
                    body = body.child(
                        computer_action_row()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(148.))
                                    .child(self.permission_package.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(148.))
                                    .child(self.permission_name.clone()),
                            ),
                    );
                    let mut permissions = computer_action_row();
                    for (label, operation) in [
                        ("Grant permission", service::AndroidPermission::Grant),
                        ("Revoke permission", service::AndroidPermission::Revoke),
                    ] {
                        permissions = permissions.child(button(label, label).on_click(
                            cx.listener(move |this, _, _, cx| {
                                let package = this.permission_package.read(cx).content.to_string();
                                let permission = this.permission_name.read(cx).content.to_string();
                                this.device_command(
                                    None,
                                    Some(AndroidCommand::Permission {
                                        operation,
                                        package,
                                        permission,
                                    }),
                                    cx,
                                );
                            }),
                        ));
                    }
                    body = body.child(permissions).child(
                        computer_action_row()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(126.))
                                    .child(self.log_filters.clone()),
                            )
                            .child(div().w(px(90.)).child(self.log_lines.clone()))
                            .child(button("android-logcat", "Read logs").on_click(cx.listener(
                                |this, _, _, cx| {
                                    let raw = this.log_lines.read(cx).content.trim().to_owned();
                                    let lines = if raw.is_empty() {
                                        200
                                    } else {
                                        match raw.parse() {
                                            Ok(lines) => lines,
                                            Err(_) => {
                                                this.status =
                                                    "Enter a log line count from 1 to 2000.".into();
                                                cx.notify();
                                                return;
                                            }
                                        }
                                    };
                                    let filters = this
                                        .log_filters
                                        .read(cx)
                                        .content
                                        .split_whitespace()
                                        .map(str::to_owned)
                                        .collect();
                                    this.device_command(
                                        None,
                                        Some(AndroidCommand::Logcat { lines, filters }),
                                        cx,
                                    );
                                },
                            ))),
                    );
                }
                body = body
                    .child(actions)
                    .child(self.url.clone())
                    .child(button("device-open-url", "Open URL").on_click(cx.listener(
                        |this, _, _, cx| {
                            let url = this.url.read(cx).content.to_string();
                            this.device_command(
                                Some(SimulatorCommand::OpenUrl { url: url.clone() }),
                                Some(AndroidCommand::OpenUrl { url }),
                                cx,
                            );
                        },
                    )))
                    .child(self.application.clone())
                    .child(
                        computer_action_row()
                            .child(button("device-launch", "Launch application").on_click(
                                cx.listener(|this, _, _, cx| {
                                    let app = this.application.read(cx).content.to_string();
                                    this.device_command(
                                        Some(SimulatorCommand::Launch {
                                            bundle: app.clone(),
                                        }),
                                        Some(AndroidCommand::Launch { component: app }),
                                        cx,
                                    );
                                }),
                            ))
                            .child(button("device-install", "Install application…").on_click(
                                cx.listener(|this, _, _, cx| {
                                    let ios = this.tab == Tab::Ios;
                                    let picker = cx.prompt_for_paths(gpui::PathPromptOptions {
                                        files: !ios,
                                        directories: ios,
                                        multiple: false,
                                        prompt: Some(
                                            if ios {
                                                "Install simulator .app"
                                            } else {
                                                "Install Android APK"
                                            }
                                            .into(),
                                        ),
                                    });
                                    cx.spawn(async move |this, cx| {
                                        if let Ok(Ok(Some(paths))) = picker.await
                                            && let Some(path) = paths.into_iter().next()
                                        {
                                            let _ = this.update(cx, |this, cx| {
                                                this.device_command(
                                                    Some(SimulatorCommand::Install {
                                                        path: path.clone(),
                                                    }),
                                                    Some(AndroidCommand::Install { path }),
                                                    cx,
                                                )
                                            });
                                        }
                                    })
                                    .detach();
                                }),
                            )),
                    );
                if self.tab == Tab::Ios {
                    body=body.child(div().text_size(px(11.)).text_color(content(0.55)).child("Touch, text, gestures and accessibility inspection use optional Facebook idb + idb_companion, pinned to this simulator UDID."))
                        .child(button("sim-idb-setup","idb setup instructions").on_click(|event, window, cx| crate::web_links::click("https://fbidb.io/idb/installation/", event, window, cx)))
                        .child(div().flex().flex_wrap().gap_1()
                            .child(button("sim-ui-tree","Inspect UI tree").on_click(cx.listener(|this,_,_,cx|this.device_command(Some(SimulatorCommand::Tree),None,cx))))
                            .child(button("sim-home","Home").on_click(cx.listener(|this,_,_,cx|this.device_command(Some(SimulatorCommand::Button{button:"HOME".into()}),None,cx))))
                            .child(button("sim-lock","Lock").on_click(cx.listener(|this,_,_,cx|this.device_command(Some(SimulatorCommand::Button{button:"LOCK".into()}),None,cx))))
                            .child(button("sim-portrait","Portrait").on_click(cx.listener(|this,_,_,cx|this.device_command(Some(SimulatorCommand::Rotate{orientation:"PORTRAIT".into()}),None,cx))))
                            .child(button("sim-landscape","Landscape").on_click(cx.listener(|this,_,_,cx|this.device_command(Some(SimulatorCommand::Rotate{orientation:"LANDSCAPE_LEFT".into()}),None,cx)))))
                        .child(div().flex().flex_wrap().gap_2().children([self.x.clone(),self.y.clone()].into_iter().map(|i|div().w(px(100.)).child(i))).child(button("sim-tap","Tap").on_click(cx.listener(|this,_,_,cx|{
                            if let(Ok(x),Ok(y))=(this.x.read(cx).content.parse(),this.y.read(cx).content.parse()){this.device_command(Some(SimulatorCommand::Tap{x,y}),None,cx);}else{this.status="Enter non-negative touch coordinates.".into();cx.notify();}
                        }))))
                        .child(div().flex().flex_wrap().gap_2().children([self.end_x.clone(),self.end_y.clone(),self.duration.clone()].into_iter().map(|i|div().w(px(100.)).child(i))).child(button("sim-swipe","Swipe to endpoint").on_click(cx.listener(|this,_,_,cx|{
                            if let(Ok(x1),Ok(y1),Ok(x2),Ok(y2),Ok(milliseconds))=(this.x.read(cx).content.parse(),this.y.read(cx).content.parse(),this.end_x.read(cx).content.parse(),this.end_y.read(cx).content.parse(),this.duration.read(cx).content.parse()){this.device_command(Some(SimulatorCommand::Swipe{x1,y1,x2,y2,milliseconds}),None,cx);}else{this.status="Enter non-negative coordinates and a duration up to 10000 milliseconds.".into();cx.notify();}
                        }))));
                }
                if self.tab == Tab::Android {
                    body =
                        body.child(
                            computer_action_row()
                                .children(
                                    [self.x.clone(), self.y.clone()]
                                        .into_iter()
                                        .map(|i| div().w(px(100.)).child(i)),
                                )
                                .child(button("android-tap", "Tap coordinates").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        if let (Ok(x), Ok(y)) = (
                                            this.x.read(cx).content.parse(),
                                            this.y.read(cx).content.parse(),
                                        ) {
                                            this.device_command(
                                                None,
                                                Some(AndroidCommand::Tap { x, y }),
                                                cx,
                                            );
                                        } else {
                                            this.status =
                                                "Enter non-negative screen coordinates.".into();
                                            cx.notify();
                                        }
                                    }),
                                )),
                        );
                }
            }
        } else if self.tab == Tab::Workflows {
            if self.workflows.is_empty() {
                body = body.child(computer_panel()
                    .child(computer_section_title("No recorded workflows"))
                    .child(computer_hint("Record actions while using Manual control, or record a demonstration in a selected desktop window.")));
            } else {
                body = body.child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child("Saved workflows"),
                );
            }
            for (path, workflow) in &self.workflows {
                let workflow = workflow.clone();
                body=body.child(div().flex().items_center().gap_2().py_2()
                    .child(icon("file-script",16.))
                    .child(div().flex_1().min_w_0().flex().flex_col().gap_1()
                        .child(div().truncate().text_size(px(12.)).child(workflow.name.clone()))
                        .child(div().text_size(px(10.)).text_color(content(0.45)).child(format!("{} actions",workflow.steps.len()))))
                    .child(button(SharedString::from(format!("replay-{}",path.display())),"Replay")
                        .on_click(cx.listener(move|_this,_,window,cx|{
                            let confirm=window.prompt(gpui::PromptLevel::Warning,"Replay this recorded workflow?",Some("The workflow operates the recorded applications and devices. Keep Stop available to revoke control."),&["Replay","Cancel"],cx);
                            let workflow=workflow.clone();
                            cx.spawn_in(window,async move|this,cx|{if matches!(confirm.await,Ok(0)){let _=this.update(cx,|this,cx|this.replay(workflow,cx));}}).detach();
                        }))));
            }
        }
        if permitted
            && matches!(self.tab, Tab::Android | Tab::Ios)
            && self.selected_device.is_some()
        {
            body = body.child(self.text.clone()).child(
                computer_action_row()
                    .child(
                        button(
                            "computer-secure-text",
                            if self.secret {
                                "Secure text enabled"
                            } else {
                                "Secure text"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.secret = !this.secret;
                            this.text.update(cx, |i, _| i.set_secret(this.secret));
                            cx.notify();
                        })),
                    )
                    .child(
                        button("computer-send-text", "Set text")
                            .on_click(cx.listener(|this, _, _, cx| this.send_text(cx))),
                    ),
            );
        }
        if permitted && self.tab == Tab::Android && self.selected_device.is_some() {
            let mut keys = computer_action_row();
            for (key, label) in [
                ("return", "Return"),
                ("escape", "Escape"),
                ("tab", "Tab"),
                ("up", "↑"),
                ("down", "↓"),
            ] {
                keys = keys.child(
                    button(label, label)
                        .on_click(cx.listener(move |this, _, _, cx| this.key(key, cx))),
                );
            }
            body = body.child(keys);
        }
        if let Some(tree) = &self.inspection {
            body = body.child(
                div()
                    .id("device-ui-inspection")
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .p_2()
                    .text_size(px(11.))
                    .child(tree.clone()),
            );
        }
        if self.tab != Tab::Desktop {
            body = body.children(self.capture_panel());
        }
        let history = self.controller.history();
        if !history.is_empty() {
            body = body.child(div().pt_3().text_size(px(12.)).child("Recent activity"));
            for line in history.iter().rev().take(12) {
                body = body.child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.5))
                        .child(line.clone()),
                );
            }
        }

        div()
            .id("computer-use")
            .debug_selector(|| "computer-use".into())
            .key_context("ComputerUse")
            .tab_group()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(background_base())
            .text_color(content(1.))
            .relative()
            .child(self.bounds.layout_probe_for(cx.weak_entity()))
            .child(
                div()
                    .pb_2()
                    .border_b_1()
                    .border_color(content(0.08))
                    .child(header)
                    .child(tabs),
            )
            .child(body)
            .when(self.busy || !self.status.is_empty(), |d| {
                d.child(
                    div()
                        .id("computer-status")
                        .role(Role::Status)
                        .max_h(px(64.))
                        .flex_shrink_0()
                        .overflow_y_scroll()
                        .border_t_1()
                        .border_color(content(0.08))
                        .bg(content(0.025))
                        .px_3()
                        .py_2()
                        .min_w_0()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(content(0.72))
                        .child(if self.busy {
                            "Working…".into()
                        } else {
                            self.status.clone()
                        }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "opt-in offscreen Metal snapshots"]
    fn capture_computer_layouts() {
        use gpui::AppContext;
        for (width, light, active, name) in [
            (320., false, false, "computer-off-narrow"),
            (390., true, true, "computer-inspector-light"),
            (1040., false, true, "computer-inspector-wide"),
        ] {
            let mut cx = crate::ui_test::context_with_appearance(light);
            let root = std::env::temp_dir().join(format!(
                "monocode-computer-ui-{}",
                monocode_core::mono::new_id()
            ));
            let view = cx
                .open_window(gpui::size(px(width), px(760.)), |_, cx| {
                    cx.new(|cx| {
                        let mut computer = ComputerUse::new(root, cx);
                        computer.permissions = Permissions {
                            accessibility: active,
                            screen_recording: active,
                            input_monitoring: active,
                            platform: "macOS".into(),
                        };
                        if active {
                            computer.controller.grant("local").unwrap();
                            computer.windows = [
                                ("Safari", "Developer documentation and API reference"),
                                ("Terminal", "monocode — zsh"),
                                ("Finder", "Projects"),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(i, (app, title))| WindowInfo {
                                app: app.into(),
                                title: title.into(),
                                id: 100 + i as u32,
                                pid: 1000 + i as i32,
                                width: 800.,
                                height: 600.,
                                x: 0.,
                                y: 0.,
                            })
                            .collect();
                            computer.selected_window = computer.windows.first().cloned();
                            computer.nodes = [
                                (0, "Window", "Developer documentation"),
                                (1, "Toolbar", ""),
                                (2, "Text field", "Search documentation"),
                                (2, "Button", "Search"),
                                (1, "Scroll area", "Article"),
                                (2, "Link", "Browse API reference"),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(i, (depth, role, label))| Node {
                                id: i.to_string(),
                                role: role.into(),
                                label: label.into(),
                                value: None,
                                depth,
                                enabled: true,
                                secure: false,
                                actions: vec![],
                                bounds: None,
                            })
                            .collect();
                            computer.desktop_commands = light;
                            computer.selected_node = Some("2".into());
                        }
                        computer
                    })
                })
                .unwrap();
            crate::ui_test::capture(&mut cx, view.into(), name);
        }
    }

    #[gpui::test]
    fn permission_disclosure_and_tab_motion_reverse_and_respect_reduce_motion(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| cx.set_reduce_motion(false));
        let root = std::env::temp_dir().join(format!(
            "monocode-computer-motion-{}",
            monocode_core::mono::new_id()
        ));
        let window = cx.add_window(|_, cx| ComputerUse::new(root, cx));
        cx.simulate_window_resize(window.into(), gpui::size(px(390.), px(720.)));
        window
            .update(cx, |view, _, cx| {
                view.permissions = Permissions::default();
                assert!(!view.permissions_open);
                assert!(!view.controller.recording());
                view.toggle_permissions(cx);
                view.permissions_slide
                    .as_ref()
                    .unwrap()
                    .freeze_elapsed(std::time::Duration::from_millis(40));
            })
            .unwrap();
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let opening = visual
            .debug_bounds("computer-permission-reveal")
            .unwrap()
            .size
            .height;
        assert!(opening > px(0.) && opening < px(114.));
        window
            .update(visual, |view, _, cx| {
                view.toggle_permissions(cx);
                assert!(!view.permissions_open);
                assert!(
                    view.permissions_slide
                        .as_ref()
                        .unwrap()
                        .at(std::time::Instant::now())
                        .0
                        > 0.
                );
                view.select_tab(Tab::Android, cx);
                view.tab_slide
                    .as_ref()
                    .unwrap()
                    .freeze_elapsed(std::time::Duration::from_millis(30));
            })
            .unwrap();
        visual.refresh().unwrap();
        let marker = visual.debug_bounds("computer-tab-indicator").unwrap();
        assert!(marker.size.width > px(70.));
        visual.update(|_, cx| cx.set_reduce_motion(true));
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("computer-permission-reveal").is_none());
        window
            .read_with(visual, |view, _| {
                assert!(view.tab_slide.is_none() && view.body_reveal.is_none());
                assert!(!view.controller.enabled());
            })
            .unwrap();
    }
    #[test]
    fn computer_control_glyphs_have_real_bundled_assets() {
        use gpui::AssetSource;
        for glyph in [
            "computer",
            "shield-alert",
            "circle-dot",
            "stop",
            "cursor-magic",
            "refresh-cw",
            "mcp-server",
            "keyboard",
            "window-restore",
            "bot",
            "eye",
            "external-link",
            "check",
            "x",
        ] {
            assert!(
                crate::assets::Assets.load(glyph).unwrap().is_some(),
                "Missing computer-control glyph {glyph}"
            );
        }
    }
    #[gpui::test]
    fn full_computer_is_a_separate_grant_and_stop_clears_it(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "monocode-full-computer-test-{}",
            std::process::id()
        ));
        let view = cx.new(|cx| ComputerUse::new(root, cx));
        view.update(cx, |view, cx| {
            assert!(!view.controller.enabled());
            view.grant("agent", cx);
            assert!(
                !view.controller.enabled(),
                "app access still requires a selection"
            );
            view.grant_desktop(cx);
            assert_eq!(
                view.controller.target(),
                Some(service::GrantTarget::Desktop)
            );
            assert_eq!(view.controller.owner().as_deref(), Some("agent"));
            assert!(view.status.starts_with("Full computer control enabled"));
            assert!(!view.busy);
            view.emergency_stop(cx);
            assert!(view.controller.target().is_none());
            assert!(!view.controller.enabled());
        });
    }
    #[gpui::test]
    fn text_is_retained_until_manual_action_can_be_dispatched(cx: &mut gpui::TestAppContext) {
        let root = std::env::temp_dir().join(format!(
            "monocode-computer-text-test-{}",
            std::process::id()
        ));
        let view = cx.new(|cx| ComputerUse::new(root, cx));
        view.update(cx, |view, cx| {
            view.secret = true;
            view.text.update(cx, |input, cx| {
                input.set_secret(true);
                input.set_text("keep this input".into(), cx);
            });
            view.busy = true;
            view.send_text(cx);
            assert_eq!(view.text.read(cx).content.as_ref(), "keep this input");
            view.busy = false;
            view.send_text(cx);
            assert_eq!(view.text.read(cx).content.as_ref(), "keep this input");
            view.emergency_stop(cx);
        });
    }

    #[gpui::test]
    fn stop_and_owner_transfer_clear_credentials_and_ignore_stale_results(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "monocode-computer-manager-test-{}",
            std::process::id()
        ));
        let view = cx.new(|cx| ComputerUse::new(root, cx));
        view.update(cx, |view, cx| {
            // An agent grant avoids listing applications or performing any OS action.
            view.selected_window = Some(WindowInfo {
                id: 1,
                pid: 123,
                app: "Fixture".into(),
                title: "Window".into(),
                x: 0.,
                y: 0.,
                width: 800.,
                height: 600.,
            });
            view.grant("agent", cx);
            view.secret = true;
            view.text.update(cx, |input, cx| {
                input.set_secret(true);
                input.set_text("private credential".into(), cx);
            });
            view.selected_node = Some("stale".into());
            let previous_generation = view.generation;
            view.busy = true;
            view.emergency_stop(cx);
            let status = view.status.clone();
            assert!(!view.controller.enabled());
            assert!(view.controller.owner().is_none());
            assert!(view.text.read(cx).content.is_empty());
            assert!(!view.secret);
            assert!(view.selected_node.is_none());
            view.finish_action(
                previous_generation,
                Action::Inspect { pid: 1 },
                Ok(json!({"nodes":[],"path":"/fixture/stale.png"})),
                cx,
            );
            assert_eq!(view.status, status);
            assert!(!view.busy);
            assert!(view.capture.is_none());
            view.text.update(cx, |input, cx| {
                input.set_text("another credential".into(), cx)
            });
            view.selected_window = Some(WindowInfo {
                id: 1,
                pid: 123,
                app: "Fixture".into(),
                title: "Window".into(),
                x: 0.,
                y: 0.,
                width: 800.,
                height: 600.,
            });
            view.grant("agent", cx);
            assert_eq!(view.controller.owner().as_deref(), Some("agent"));
            assert!(view.text.read(cx).content.is_empty());
            view.controller.grant("local").unwrap();
            view.run(Action::Wait { milliseconds: 0 }, cx);
            view.emergency_stop(cx);
            view.selected_window = Some(WindowInfo {
                id: 1,
                pid: 123,
                app: "Fixture".into(),
                title: "Window".into(),
                x: 0.,
                y: 0.,
                width: 800.,
                height: 600.,
            });
            view.grant("agent", cx);
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.controller.owner().as_deref(), Some("agent"));
            assert!(view.status.starts_with("Agent control enabled"));
            assert!(!view.busy);
            view.emergency_stop(cx);
        });
    }
}
