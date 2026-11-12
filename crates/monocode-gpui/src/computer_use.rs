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
    body_reveal: Option<PaneReveal>,
    permissions_open: bool,
    permissions_slide: Option<PaneSlide>,
    permissions: Permissions,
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
        let mut this = Self {
            controller: Controller::new(root),
            focus: cx.focus_handle(),
            tab: Tab::Desktop,
            tab_slide: None,
            tab_bounds: AnchorSlot::default(),
            body_reveal: None,
            permissions_open: false,
            permissions_slide: None,
            permissions: service::permissions(),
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
            status: "Stopped. Enable control to inspect and operate a selected app or emulator."
                .into(),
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
    fn grant_desktop(&mut self, cx: &mut Context<Self>) {
        match self
            .controller
            .grant_target("agent", service::GrantTarget::Desktop)
        {
            Ok(()) => {
                self.generation += 1;
                self.busy = false;
                self.clear_target_input(cx);
                self.status = "Full computer control enabled across desktop apps. Stop revokes access immediately.".into();
            }
            Err(error) => self.status = error,
        }
        cx.notify();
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
            Err(error) => self.status = error,
        }
        cx.notify();
    }
    fn clear_target_input(&mut self, cx: &mut Context<Self>) {
        self.windows.clear();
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
        .h(px(26.))
        .px_2()
        .flex()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(content(0.))
        .text_size(px(12.))
        .text_color(content(0.65))
        .hover(|d| {
            d.bg(content(0.08))
                .border_color(content(0.1))
                .text_color(content(1.))
        })
        .active(|d| d.bg(content(0.12)).text_color(content(1.)))
        .child(div().min_w_0().truncate().child(label))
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
        let header = div()
            .flex()
            .items_center()
            .gap_1()
            .px_3()
            .h(px(40.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(content(0.07))
            .child(icon("computer", 15.).text_color(content(0.6)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl_1()
                    .text_size(px(12.))
                    .child("Computer Use"),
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
                    "computer-refresh",
                    "refresh-cw",
                    "Refresh windows or devices",
                )
                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                icon_button(
                    "computer-export",
                    "mcp-server",
                    "Copy agent MCP configuration",
                )
                .on_click(cx.listener(|this, _, _, cx| this.export(cx))),
            )
            .child(
                icon_button("computer-stop", "stop", "Stop and revoke all control")
                    .debug_selector(|| "computer-stop".into())
                    .when(self.controller.enabled(), |d| {
                        d.bg(content(0.07)).text_color(accent_color())
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.emergency_stop(cx))),
            );
        let mut controls = div().flex().items_center().gap_1().px_3().py_2().min_w_0();
        controls = controls
            .child(
                button("computer-grant-local", "Manual")
                    .child(icon("cursor-magic", 13.))
                    .gap_1p5()
                    .when(permitted, |d| d.bg(content(0.09)).text_color(content(1.)))
                    .on_click(cx.listener(|this, _, _, cx| this.grant("local", cx))),
            )
            .child(
                button("computer-grant-agent", "Agent")
                    .child(icon("bot", 13.))
                    .gap_1p5()
                    .when(
                        owner.as_deref() == Some("agent")
                            && self.controller.target() != Some(service::GrantTarget::Desktop),
                        |d| d.bg(content(0.09)).text_color(content(1.)),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.grant("agent", cx))),
            )
            .when(self.tab == Tab::Desktop, |d| {
                d.child(
                    button("computer-grant-desktop", "Full computer")
                        .debug_selector(|| "computer-grant-desktop".into())
                        .when(
                            self.controller.target() == Some(service::GrantTarget::Desktop),
                            |d| d.bg(content(0.09)).text_color(content(1.)),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.grant_desktop(cx))),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .pl_2()
                    .text_size(px(11.))
                    .text_color(content(0.45))
                    .child(match self.controller.target() {
                        Some(service::GrantTarget::Desktop) => "All desktop apps".into(),
                        Some(service::GrantTarget::Application { app, .. }) => app,
                        Some(service::GrantTarget::Simulator { .. }) => "iOS Simulator".into(),
                        Some(service::GrantTarget::Android { .. }) => "Android device".into(),
                        None => {
                            if owner.is_some() {
                                "Select a target".into()
                            } else {
                                "Control off".into()
                            }
                        }
                    }),
            );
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
            .mb_2()
            .h(px(30.))
            .relative()
            .flex()
            .rounded_md()
            .bg(content(0.035))
            .child(self.tab_bounds.layout_probe())
            .child(
                div()
                    .debug_selector(|| "computer-tab-indicator".into())
                    .absolute()
                    .left(px(tab_position * tab_width + 2.))
                    .top(px(2.))
                    .w(px((tab_width - 4.).max(0.)))
                    .h(px(26.))
                    .rounded(px(5.))
                    .bg(content(0.08)),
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
                    .text_size(px(11.))
                    .text_color(content(if self.tab == tab { 1. } else { 0.5 }))
                    .hover(|d| d.text_color(content(1.)))
                    .active(|d| d.bg(content(0.06)))
                    .child(icon(glyph, 13.))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.select_tab(tab, cx))),
            );
        }
        let mut permissions = div()
            .id("computer-permission-details")
            .debug_selector(|| "computer-permission-details".into())
            .mx_3()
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
            .gap_2()
            .p_3()
            .opacity(body_opacity);
        if self.tab == Tab::Desktop && self.windows.is_empty() {
            body=body.child(div().id("computer-empty-state").debug_selector(||"computer-empty-state".into())
                .flex_1().min_h(px(140.)).flex().flex_col().items_center().justify_center().gap_2().px_4()
                .child(icon("computer",28.).text_color(content(0.3)))
                .child(div().text_size(px(13.)).text_color(content(0.75)).child(if permitted{"No windows found"}else if owner.as_deref() == Some("agent"){"Agent control active"}else{"Choose a control mode"}))
                .child(div().max_w(px(260.)).text_size(px(11.)).line_height(px(17.)).text_color(content(0.45))
                    .child(if permitted{"Refresh to list available application windows."}else if owner.as_deref() == Some("agent"){"The agent can use the granted apps through Computer Use. Stop revokes access."}else{"Manual lists windows. Agent controls your selected app; Full computer allows all desktop apps."})));
        }
        if self.tab == Tab::Desktop {
            if !self.windows.is_empty() {
                body = body.child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child("Application windows"),
                );
            }
            for w in self.windows.iter().take(150) {
                let selected = self.selected_window.as_ref().is_some_and(|s| s.id == w.id);
                let window = w.clone();
                body = body.child(
                    button(
                        SharedString::from(format!("computer-window-{}", w.id)),
                        format!(
                            "{} · {}",
                            w.app,
                            if w.title.is_empty() {
                                format!("Window {}", w.id)
                            } else {
                                w.title.clone()
                            }
                        ),
                    )
                    .when(selected, |d| d.bg(content(0.1)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.controller.recording() {
                            this.finish_recording(cx);
                        }
                        this.selected_window = Some(window.clone());
                        this.run(Action::Inspect { pid: window.pid }, cx);
                    })),
                );
            }
            if let Some(window) = self.selected_window.clone() {
                let id = window.id;
                let pid = window.pid;
                body = body.child(
                    div()
                        .flex()
                        .gap_1()
                        .child(button("computer-inspect", "Inspect again").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.run(Action::Inspect { pid }, cx)
                            }),
                        ))
                        .child(button("computer-screenshot", "Capture window").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.run(Action::Screenshot { window: id }, cx)
                            }),
                        )),
                );
                body =
                    body.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(div().w(px(85.)).child(self.x.clone()))
                            .child(div().w(px(85.)).child(self.y.clone()))
                            .child(button("desktop-click", "Click coordinates").on_click(
                                cx.listener(move |this, _, _, cx| {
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
                                }),
                            ))
                            .child(
                                button("desktop-scroll-up", "Scroll up").on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.run(Action::Scroll { pid, lines: 5 }, cx)
                                    },
                                )),
                            )
                            .child(button("desktop-scroll-down", "Scroll down").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.run(Action::Scroll { pid, lines: -5 }, cx)
                                }),
                            )),
                    );
                let mut nodes = div()
                    .id("computer-nodes")
                    .flex()
                    .flex_col()
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .border_1()
                    .border_color(content(0.08))
                    .rounded_md();
                for node in &self.nodes {
                    let id = node.id.clone();
                    let selected = self.selected_node.as_deref() == Some(&node.id);
                    nodes = nodes.child(
                        button(
                            SharedString::from(format!("node-{}", node.id)),
                            format!(
                                "{}{}{}",
                                if node.depth > 0 { "  " } else { "" },
                                node.role,
                                if node.label.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        " · {}",
                                        node.label.chars().take(100).collect::<String>()
                                    )
                                }
                            ),
                        )
                        .when(selected, |d| d.bg(content(0.12)))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.select_node(id.clone(), cx)),
                        ),
                    );
                }
                body = body.child(nodes);
            }
            if let Some(node) = self.selected_node.clone() {
                let press = node.clone();
                body = body.child(div().flex().gap_1().child(
                    button("computer-press", "Press selected control").on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.run(
                                Action::Press {
                                    node: press.clone(),
                                },
                                cx,
                            )
                        },
                    )),
                ));
                let geometry = node.clone();
                body = body.child(
                    div()
                        .flex()
                        .gap_2()
                        .children(
                            [
                                self.x.clone(),
                                self.y.clone(),
                                self.width.clone(),
                                self.height.clone(),
                            ]
                            .into_iter()
                            .map(|input| div().w(px(85.)).child(input)),
                        )
                        .child(
                            button("computer-window-geometry", "Move / resize window").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let values = [&this.x, &this.y, &this.width, &this.height]
                                        .map(|i| i.read(cx).content.parse::<f64>());
                                    if let [Ok(x), Ok(y), Ok(width), Ok(height)] = values {
                                        this.run(
                                            Action::MoveWindow {
                                                node: geometry.clone(),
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
                        ),
                );
            }
        } else if self.tab == Tab::Ios || self.tab == Tab::Android {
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
                                    body = body.child(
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
                        body = body.child(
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
            if self.selected_device.is_some() {
                let mut actions = div().flex().flex_wrap().gap_1();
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
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_1().child(self.permission_package.clone()))
                            .child(div().flex_1().child(self.permission_name.clone())),
                    );
                    let mut permissions = div().flex().gap_1();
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
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_1().child(self.log_filters.clone()))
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
                        div()
                            .flex()
                            .gap_1()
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
                        .child(button("sim-idb-setup","idb setup instructions").on_click(|_,_,cx|cx.open_url("https://fbidb.io/idb/installation/")))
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
                            div()
                                .flex()
                                .gap_2()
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
        } else {
            if self.workflows.is_empty() {
                body=body.child(div().flex_1().min_h(px(160.)).flex().flex_col().items_center().justify_center().gap_2().px_4()
                    .child(icon("file-script",28.).text_color(content(0.3)))
                    .child(div().text_size(px(13.)).text_color(content(0.75)).child("No recorded workflows"))
                    .child(div().max_w(px(260.)).text_size(px(11.)).line_height(px(17.)).text_color(content(0.45))
                        .child("Choose Manual control and record actions, or select a desktop window to record a demonstration.")));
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
        if (self.tab == Tab::Desktop && self.selected_node.is_some())
            || (matches!(self.tab, Tab::Android | Tab::Ios) && self.selected_device.is_some())
        {
            body = body.child(self.text.clone()).child(
                div()
                    .flex()
                    .gap_2()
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
        if self.selected_window.is_some() || self.tab == Tab::Android {
            let mut keys = div().flex().gap_1();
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
        if let Some(path) = &self.capture {
            body = body
                .child(
                    div().max_h(px(420.)).child(
                        img(path.clone())
                            .w_full()
                            .max_h(px(420.))
                            .object_fit(gpui::ObjectFit::Contain),
                    ),
                )
                .child(
                    button("computer-open-capture", "Open screenshot").on_click({
                        let path = path.clone();
                        move |_, _, cx| {
                            cx.reveal_path(&path);
                        }
                    }),
                );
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
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .bg(background_base())
            .text_color(content(1.))
            .child(header)
            .child(controls)
            .child(tabs)
            .when(
                self.permissions_open || self.permissions_slide.is_some(),
                |d| {
                    d.child(
                        div()
                            .debug_selector(|| "computer-permission-reveal".into())
                            .h(px(114. * permission_progress))
                            .opacity(permission_progress)
                            .overflow_hidden()
                            .flex_shrink_0()
                            .child(permissions),
                    )
                },
            )
            .when(missing_permissions > 0 && self.tab == Tab::Desktop, |d| {
                d.child(
                    div().px_3().pb_2().child(
                        button(
                            "computer-permission-summary",
                            if self.permissions_open {
                                "Hide permission details".into()
                            } else {
                                format!("{} permissions need setup", missing_permissions)
                            },
                        )
                        .child(icon("shield-alert", 12.))
                        .gap_1p5()
                        .text_size(px(10.))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_permissions(cx))),
                    ),
                )
            })
            .child(body)
            .child(
                div()
                    .id("computer-status")
                    .role(Role::Status)
                    .max_h(px(84.))
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(content(0.06))
                    .px_3()
                    .py_2()
                    .min_w_0()
                    .text_size(px(10.))
                    .line_height(px(15.))
                    .text_color(content(0.5))
                    .child(if self.busy {
                        "Working. Stop remains available.".into()
                    } else {
                        self.status.clone()
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
