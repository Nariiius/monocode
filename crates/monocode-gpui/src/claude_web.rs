//! A normal Claude website window for each explicitly selected account. The
//! adapter acts only on claude.ai; login remains an ordinary human interaction.
pub(crate) mod actions;
mod activity;
#[cfg(all(feature = "ui-audit", target_os = "macos"))]
mod audit;
mod downloads;
mod generated_files;
pub(crate) mod usage;
use crate::{
    browser::page::{Event as PageEvent, Page},
    theme::*,
};
use gpui::{
    App, AppContext, Context, Entity, Global, Render, Role, Subscription, Task, TitlebarOptions,
    Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, size,
};
use monocode_core::{
    accounts,
    browser::{self, Profile, Tab},
    provider::{
        Event, Kind,
        claude_web::{self as transport, Call},
    },
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const START_URL: &str = "https://claude.ai/new";
const LOAD_TIMEOUT: Duration = Duration::from_secs(45);
const TURN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long a finished reply may stay unattributed before the turn fails with an explanation.
const UNOWNED_GRACE: Duration = Duration::from_secs(30);
const SETTLE: Duration = Duration::from_millis(1200);

fn rendered_prompt(prompt: &str) -> String {
    use pulldown_cmark::{Event as MarkdownEvent, Parser, Tag, TagEnd};
    let mut text = String::new();
    for event in Parser::new(prompt) {
        match event {
            MarkdownEvent::Text(value)
            | MarkdownEvent::Code(value)
            | MarkdownEvent::Html(value)
            | MarkdownEvent::InlineHtml(value)
            | MarkdownEvent::InlineMath(value)
            | MarkdownEvent::DisplayMath(value) => text.push_str(&value),
            MarkdownEvent::Start(
                Tag::Emphasis
                | Tag::Strong
                | Tag::Strikethrough
                | Tag::Link { .. }
                | Tag::Image { .. },
            )
            | MarkdownEvent::End(
                TagEnd::Emphasis
                | TagEnd::Strong
                | TagEnd::Strikethrough
                | TagEnd::Link
                | TagEnd::Image,
            ) => (),
            MarkdownEvent::Start(_)
            | MarkdownEvent::End(_)
            | MarkdownEvent::SoftBreak
            | MarkdownEvent::HardBreak
            | MarkdownEvent::Rule => text.push(' '),
            _ => (),
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// Claude also renders user messages as paragraphs with inline Markdown only.
// A plain prefix prevents CommonMark from consuming literal list/heading markers
// or treating our context wrapper as an HTML block. Compare the entire result.
fn rendered_inline_prompt(prompt: &str) -> String {
    const PREFIX: &str = "monocode-inline";
    prompt
        .lines()
        .map(|line| {
            let rendered = rendered_prompt(&format!("{PREFIX} {line}"));
            rendered
                .strip_prefix(PREFIX)
                .unwrap_or(&rendered)
                .trim()
                .to_owned()
        })
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

struct Hub {
    root: PathBuf,
    windows: HashMap<String, WindowHandle<WebView>>,
}
impl Global for Hub {}

pub(crate) fn install(root: PathBuf, cx: &mut App) {
    if cx.try_global::<Hub>().is_some() {
        return;
    }
    cx.set_global(Hub {
        root,
        windows: HashMap::new(),
    });
    let calls = transport::connect();
    cx.spawn(async move |cx| {
        while let Ok(call) = calls.recv().await {
            cx.update(|cx| {
                if call.cancel.load(Ordering::Relaxed) {
                    let _ = call.events.send(Err(
                        "Claude Web request was cancelled before it started".into(),
                    ));
                    return;
                }
                let id = call.request.settings.account.id.clone();
                match ensure_account(&id, cx) {
                    Ok(window) => {
                        let mut call = Some(call);
                        if window
                            .update(cx, |view, _, cx| {
                                view.begin(call.take().unwrap(), cx);
                            })
                            .is_err()
                            && let Some(call) = call
                        {
                            let _ = call.events.send(Err(
                                "Claude Web window closed before the request started".into(),
                            ));
                        }
                    }
                    Err(error) => {
                        let _ = call.events.send(Err(error));
                    }
                }
            });
        }
    })
    .detach();
}

/// Composer controls use the same account host and DOM adapter as the account window.
/// This never reveals the host or changes a website draft.
pub(crate) fn composer_control(
    id: &str,
    action: &'static str,
    input: Value,
    cx: &mut App,
) -> Result<async_channel::Receiver<Result<Value, String>>, String> {
    let window = ensure_account(id, cx)?;
    let (send, receive) = async_channel::bounded(1);
    window
        .update(cx, |view, _, cx| {
            if view.active.is_some() || !view.queue.is_empty() {
                let _ = send.try_send(Err(
                    "Wait for Claude to finish before changing models or thinking.".into(),
                ));
                return;
            }
            view.page.read(cx).claude(action, &input, move |result| {
                let _ = send.try_send(result);
            });
        })
        .map_err(|e| e.to_string())?;
    Ok(receive)
}

fn account_directory(root: &Path, id: &str) -> Result<PathBuf, String> {
    if id != accounts::DEFAULT && uuid_id(id.strip_prefix("account-").unwrap_or(id)).is_none() {
        return Err("Invalid Claude Web account identity".into());
    }
    Ok(root.join("provider-accounts").join("claude-web").join(id))
}
fn uuid_id(id: &str) -> Option<()> {
    // Provider account IDs use UUIDs. Keep their paths independent of labels.
    (id.len() == 36
        && id.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        }))
    .then_some(())
}
fn login_popup(url: &str) -> bool {
    [
        "https://claude.ai/",
        "https://accounts.google.com/",
        "https://appleid.apple.com/",
        "https://account.apple.com/",
    ]
    .iter()
    .any(|origin| url.starts_with(origin))
}
fn account_window_options(cx: &App, label: &str) -> WindowOptions {
    WindowOptions {
        // Routine turns share this background host. Only open_account may
        // reveal it for an explicit sign-in/account action.
        show: false,
        focus: false,
        window_bounds: Some(WindowBounds::Windowed(gpui::Bounds::centered(
            None,
            size(px(920.), px(760.)),
            cx,
        ))),
        window_min_size: Some(size(px(480.), px(400.))),
        titlebar: Some(TitlebarOptions {
            title: Some(format!("Claude Web - {label}").into()),
            ..Default::default()
        }),
        window_background: window_backdrop(!is_light()),
        app_id: Some("dev.usemono.gpui.claude-web".into()),
        ..Default::default()
    }
}
fn ensure_account(id: &str, cx: &mut App) -> Result<WindowHandle<WebView>, String> {
    #[cfg(not(target_os = "macos"))]
    return Err("Claude Web currently requires macOS".into());
    #[cfg(target_os = "macos")]
    {
        let hub = cx
            .try_global::<Hub>()
            .ok_or("Claude Web is not initialized")?;
        let existing = hub.windows.get(id).copied();
        let directory = account_directory(&hub.root, id)?;
        let account = crate::accounts::get(cx).map(|center| {
            center
                .read(cx)
                .book
                .list(Kind::ClaudeWeb)
                .into_iter()
                .find(|a| a.id == id)
        });
        if id != accounts::DEFAULT && matches!(account, Some(None)) {
            return Err(
                "This Claude Web account was removed. Select another account before sending."
                    .into(),
            );
        }
        if let Some(window) = existing
            && window.update(cx, |_, _, _| ()).is_ok()
        {
            return Ok(window);
        }
        std::fs::create_dir_all(directory.join("downloads")).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| e.to_string())?;
        }
        let label = account.flatten().map(|a| a.label).unwrap_or_else(|| {
            if id == accounts::DEFAULT {
                "Default account".into()
            } else {
                "Claude Web account".into()
            }
        });
        let account_id = id.to_owned();
        let profile = Profile {
            id: browser::store_identity(&directory, id),
            name: label.clone(),
            ..Profile::default()
        };
        let window = cx
            .open_window(account_window_options(cx, &label), |window, cx| {
                let view = cx.new(|cx| WebView::new(account_id, label, directory, profile, cx));
                #[cfg(feature = "ui-audit")]
                if let Some(directory) = std::env::var_os("MONOCODE_WEB_AUDIT_DIR") {
                    crate::audit_capture::install_at(directory.into(), window, cx);
                }
                window.on_window_should_close(cx, move |window, _| {
                    // Keep the account host and accepted turn alive. Explicit
                    // Stop/sign-out still cancel; dismissing the website does not.
                    #[cfg(not(test))]
                    crate::traffic_lights::hide(window);
                    #[cfg(test)]
                    window.minimize_window();
                    false
                });
                view
            })
            .map_err(|e| e.to_string())?;
        cx.global_mut::<Hub>().windows.insert(id.into(), window);
        Ok(window)
    }
}

pub(crate) fn last_model(id: &str, cx: &App) -> Option<String> {
    let hub = cx.try_global::<Hub>()?;
    crate::web_chat::load_model(&account_directory(&hub.root, id).ok()?)
}
pub(crate) fn open_account(id: &str, cx: &mut App) -> Result<(), String> {
    ensure_account(id, cx)?
        .update(cx, |_, window, _| window.activate_window())
        .map_err(|e| e.to_string())
}
pub(crate) fn navigate(id: &str, url: &str, cx: &mut App) -> Result<(), String> {
    ensure_account(id, cx)?
        .update(cx, |view, _, cx| {
            view.page.update(cx, |page, _| page.navigate(url))
        })
        .map_err(|e| e.to_string())?
}
pub(crate) fn stop_account(id: &str, cx: &mut App) {
    if let Some(window) = cx
        .try_global::<Hub>()
        .and_then(|hub| hub.windows.get(id))
        .copied()
    {
        let _ = window.update(cx, |view, _, cx| {
            view.cancel("Claude Web account stopped", cx)
        });
    }
}
/// Remove only this account's WebKit login. Keep metadata until the completion
/// callback, because clearing data is asynchronous in WebKit.
pub(crate) fn forget_account(
    id: &str,
    cx: &mut App,
    reply: impl FnOnce(Result<(), String>) + 'static,
) {
    let Some(hub) = cx.try_global::<Hub>() else {
        reply(Err("Claude Web is not initialized".into()));
        return;
    };
    let directory = match account_directory(&hub.root, id) {
        Ok(v) => v,
        Err(e) => {
            reply(Err(e));
            return;
        }
    };
    stop_account(id, cx);
    if let Some(window) = cx.global_mut::<Hub>().windows.remove(id) {
        let _ = window.update(cx, |_, window, _| {
            window.remove_window();
        });
    }
    let profile_id = browser::store_identity(&directory, id);
    clear_profile(&directory.join("downloads"), &profile_id, reply);
}

#[cfg(target_os = "macos")]
fn clear_profile(
    directory: &Path,
    profile: &str,
    reply: impl FnOnce(Result<(), String>) + 'static,
) {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_foundation::{NSDate, NSString, NSUUID};
    use objc2_web_kit::WKWebsiteDataStore;
    use std::cell::RefCell;
    let Some(mtm) = MainThreadMarker::new() else {
        reply(Err(
            "Claude Web login cleanup must run on the main thread".into()
        ));
        return;
    };
    let identity = browser::store_identity(directory, profile);
    let Some(uuid) = NSUUID::initWithUUIDString(NSUUID::alloc(), &NSString::from_str(&identity))
    else {
        reply(Err("Invalid Claude Web storage identity".into()));
        return;
    };
    let reply = RefCell::new(Some(reply));
    let callback = block2::RcBlock::new(move || {
        if let Some(reply) = reply.borrow_mut().take() {
            reply(Ok(()));
        }
    });
    unsafe {
        let store = WKWebsiteDataStore::dataStoreForIdentifier(&uuid, mtm);
        store.removeDataOfTypes_modifiedSince_completionHandler(
            &WKWebsiteDataStore::allWebsiteDataTypes(mtm),
            &NSDate::distantPast(),
            &callback,
        );
    }
}
#[cfg(not(target_os = "macos"))]
fn clear_profile(_: &Path, _: &str, reply: impl FnOnce(Result<(), String>) + 'static) {
    reply(Err("Claude Web currently requires macOS".into()));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Checking,
    Loading,
    Preparing,
    Submitting,
    Receiving,
}
struct Active {
    call: Call,
    nonce: String,
    stage: Stage,
    expected: String,
    started: Instant,
    pending: Option<Instant>,
    baseline_assistants: u64,
    baseline_assistant_id: String,
    baseline_users: u64,
    last_text: String,
    activity: activity::Activity,
    changed: Instant,
    /// First time the page showed a finished reply that we could not attribute to our message.
    unowned_since: Option<Instant>,
    bound: Option<String>,
    files: generated_files::Transfer,
}
struct WebView {
    id: String,
    #[cfg(all(feature = "ui-audit", target_os = "macos"))]
    audit_last: String,
    label: String,
    page: Entity<Page>,
    url: String,
    status: String,
    active: Option<Active>,
    queue: VecDeque<Call>,
    usage: usage::State,
    controls: Value,
    controls_pending: bool,
    last_control_check: Instant,
    downloads: downloads::Downloads,
    directory: PathBuf,
    saved_model: String,
    _events: Subscription,
    _tick: Task<()>,
}
impl WebView {
    fn new(
        id: String,
        label: String,
        directory: PathBuf,
        profile: Profile,
        cx: &mut Context<Self>,
    ) -> Self {
        let page = cx.new(|cx| {
            Page::new(
                Tab {
                    url: START_URL.into(),
                    ..Tab::default()
                },
                profile,
                directory.join("downloads"),
                cx,
            )
        });
        let events =
            cx.subscribe(&page, |this, _, event, cx| {
                match event {
                    PageEvent::Loaded { url, .. } => {
                        this.url = url.clone();
                    }
                    PageEvent::Failed(error) => this.status = error.clone(),
                    PageEvent::Download { key, path, state } => {
                        this.generated_download(*key, path, state, cx);
                        this.downloads.update(*key, path, state)
                    }
                    // Login popups remain human-operated in the same private profile.
                    PageEvent::Popup(url)
                        if this.active.as_ref().is_none_or(|a| {
                            matches!(a.stage, Stage::Checking | Stage::Loading)
                        }) && login_popup(url) =>
                    {
                        let _ = this.page.update(cx, |page, _| page.navigate(url));
                    }
                    _ => (),
                }
                cx.notify();
            });
        let tick = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if this.update(cx, |this, cx| this.poll(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            id,
            #[cfg(all(feature = "ui-audit", target_os = "macos"))]
            audit_last: String::new(),
            label,
            page,
            url: START_URL.into(),
            status: "Sign in here once. This account keeps its own Claude conversations.".into(),
            active: None,
            queue: VecDeque::new(),
            usage: usage::State::load(&directory),
            controls: Value::Null,
            controls_pending: false,
            last_control_check: Instant::now() - Duration::from_secs(2),
            downloads: downloads::Downloads::new(directory.join("downloads")),
            saved_model: crate::web_chat::load_model(&directory).unwrap_or_default(),
            directory,
            _events: events,
            _tick: tick,
        }
    }
    /// An account owns one web page. Other conversations wait without
    /// replacing its active request, draft or saved thread binding.
    fn begin(&mut self, call: Call, cx: &mut Context<Self>) {
        if call.cancel.load(Ordering::Acquire) {
            let _ = call.events.send(Err(
                "Claude Web request was cancelled before it started".into()
            ));
            return;
        }
        if call.request.settings.account.id != self.id {
            let _ = call.events.send(Err(
                "Claude Web account changed before the request started".into()
            ));
            return;
        }
        if let Some(binding) = call.request.provider_id.as_deref()
            && let Err(error) = transport::thread_for(binding, &self.id)
        {
            let _ = call.events.send(Err(error));
            return;
        }
        if self.active.is_some() || !self.queue.is_empty() {
            if self.queue.len() >= 32 {
                let _=call.events.send(Err("This Claude Web account has 32 waiting turns. This message was not sent; keep it in the conversation queue.".into()));
                return;
            }
            if call
                .events
                .send(Ok(vec![Event::Status(
                    "Queued for this Claude Web account…".into(),
                )]))
                .is_ok()
            {
                self.queue.push_back(call);
                cx.notify();
            }
            return;
        }
        self.activate(call, cx);
    }
    fn advance_queue(&mut self, cx: &mut Context<Self>) {
        self.queue.retain(|call| {
            if call.cancel.load(Ordering::Acquire) {
                let _ = call.events.send(Err(
                    "Queued Claude Web request was cancelled before sending".into(),
                ));
                false
            } else {
                true
            }
        });
        if self.active.is_none()
            && let Some(call) = self.queue.pop_front()
        {
            self.activate(call, cx);
        }
    }
    fn clear_queue(&mut self, reason: &str) {
        for call in self.queue.drain(..) {
            let _ = call
                .events
                .send(Err(format!("{reason}. The queued message was not sent.")));
        }
    }
    fn activate(&mut self, call: Call, cx: &mut Context<Self>) {
        if call.cancel.load(Ordering::Relaxed) {
            let _ = call.events.send(Err(
                "Claude Web request was cancelled before it started".into()
            ));
            return;
        }
        if call.request.settings.account.id != self.id {
            let _ = call.events.send(Err(
                "Claude Web account changed before the request started".into()
            ));
            return;
        }
        let expected = match call.request.provider_id.as_deref() {
            Some(binding) => match transport::thread_for(binding, &self.id) {
                Ok(url) => url,
                Err(e) => {
                    let _ = call.events.send(Err(e));
                    return;
                }
            },
            None => START_URL.into(),
        };
        let _ = call
            .events
            .send(Ok(vec![Event::Status("Connecting to Claude…".into())]));
        self.status = "Connecting to Claude…".into();
        self.active = Some(Active {
            call,
            nonce: monocode_core::mono::new_id(),
            stage: Stage::Checking,
            expected,
            started: Instant::now(),
            pending: None,
            baseline_assistants: 0,
            baseline_assistant_id: String::new(),
            baseline_users: 0,
            last_text: String::new(),
            activity: activity::Activity::default(),
            changed: Instant::now(),
            unowned_since: None,
            bound: None,
            files: generated_files::Transfer::default(),
        });
        cx.notify();
    }
    fn cancel(&mut self, reason: &str, cx: &mut Context<Self>) {
        self.clear_queue(reason);
        self.cancel_usage(reason, cx);
        self.cancel_current(reason, cx);
    }
    fn cancel_current(&mut self, reason: &str, cx: &mut Context<Self>) {
        if let Some(active) = self.active.take() {
            active.call.cancel.store(true, Ordering::Relaxed);
            // Stop only our submitted turn on its original thread. A subsequent
            // manual navigation cannot make Stop act on an unrelated chat.
            if matches!(active.stage, Stage::Submitting | Stage::Receiving) {
                self.page.read(cx).claude(
                    "stop",
                    &json!({"nonce":active.nonce,"expectedUrl":active.bound}),
                    |_| {},
                );
            }
            let _ = active.call.events.send(Err(reason.into()));
        }
        self.page.update(cx, |page, _| page.lock(false));
        self.status = reason.into();
        cx.notify();
    }
    fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        // A failed/uncertain send must not trigger another automatic web send.
        self.clear_queue("The preceding Claude Web turn did not complete; retry explicitly");
        if let Some(active) = self.active.take() {
            if matches!(active.stage, Stage::Submitting | Stage::Receiving) {
                self.page.read(cx).claude(
                    "stop",
                    &json!({"nonce":active.nonce,"expectedUrl":active.bound}),
                    |_| {},
                );
            }
            let _ = active.call.events.send(Err(error.clone()));
        }
        self.page.update(cx, |page, _| page.lock(false));
        self.status = error;
        cx.notify();
    }
    fn poll(&mut self, cx: &mut Context<Self>) {
        #[cfg(all(feature = "ui-audit", target_os = "macos"))]
        self.audit_poll(cx);
        self.poll_usage(cx);
        self.advance_queue(cx);
        let Some(active) = &self.active else {
            if self.last_control_check.elapsed() >= Duration::from_secs(1) {
                self.control_action("status", json!({}), cx);
            }
            return;
        };
        if active.call.cancel.load(Ordering::Relaxed) {
            self.cancel_current("Claude Web stopped", cx);
            return;
        }
        if active.started.elapsed() > TURN_TIMEOUT {
            self.cancel("Claude Web did not finish within ten minutes. Check the website before retrying; the message may already have been sent.", cx);
            return;
        }
        if let Some(pending) = active.pending {
            if pending.elapsed() > Duration::from_secs(15) {
                self.fail("Claude Web did not answer the page check. Check the website before retrying; Monocode will not resend automatically.".into(), cx);
            }
            return;
        }
        if active.files.waiting.is_some() {
            self.poll_generated_download(cx);
            return;
        }
        let input = json!({"nonce":active.nonce,"expectedUrl":active.bound,"includeTokens":true});
        self.issue("status", input, cx);
    }
    fn issue(&mut self, action: &'static str, input: Value, cx: &mut Context<Self>) {
        let Some(active) = &mut self.active else {
            return;
        };
        active.pending = Some(Instant::now());
        let nonce = active.nonce.clone();
        let file_index =
            (action == "download_file").then(|| input["index"].as_u64().unwrap_or(0) as usize);
        let weak = cx.entity().downgrade();
        let app = cx.to_async();
        self.page.read(cx).claude(action, &input, move |result| {
            let _ = weak.update(&mut app.clone(), |this, cx| {
                if this.active.as_ref().is_none_or(|a| a.nonce != nonce) {
                    return;
                }
                this.active.as_mut().unwrap().pending = None;
                if file_index
                    .is_some_and(|index| !this.active.as_ref().unwrap().files.is_file(index))
                {
                    return;
                }
                this.response(action, result, cx);
            });
        });
    }
    /// Keep the last model the website reported so the next launch can show it at once.
    fn remember_model(&mut self) {
        let label = self.controls["modelLabel"]
            .as_str()
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .filter(|s| !s.is_empty() && s.len() <= 200);
        if let Some(label) = label
            && label != self.saved_model
        {
            crate::web_chat::save_model(&self.directory, &label);
            self.saved_model = label;
        }
    }
    fn control_action(&mut self, action: &'static str, input: Value, cx: &mut Context<Self>) {
        if self.controls_pending || (action != "status" && self.active.is_some()) {
            return;
        }
        self.controls_pending = true;
        self.last_control_check = Instant::now();
        let weak = cx.weak_entity();
        let app = cx.to_async();
        self.page.read(cx).claude(action,&input,move |result| {
            let _=weak.update(&mut app.clone(),|this,cx| {
                this.controls_pending=false;
                match result {
                    Ok(value)=>{ if value["controls"].is_object() { this.controls=value["controls"].clone(); } this.remember_model();
                        if action=="open_model_menu" { this.status="Choose a model in the website menu. Only options exposed by this account are available.".into(); }
                    }
                    Err(error) if action!="status"=>this.status=error,
                    Err(_)=>(),
                }
                cx.notify();
            });
        });
    }
    fn web_controls(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let idle = self.active.is_none() && !self.controls_pending;
        let label = self.controls["modelLabel"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Website model")
            .chars()
            .take(70)
            .collect::<String>();
        let model_available = self.controls["modelMenuAvailable"] == true;
        let thinking = self.controls["thinkingEnabled"].as_bool();
        let thinking_available = self.controls["thinkingAvailable"] == true && thinking.is_some();
        let button = |id: &'static str, label: String, enabled: bool| {
            crate::settings::widgets::secondary_button(id, label.clone(), false, !enabled)
                .max_w(px(300.))
                .min_w_0()
                .child(div().min_w_0().truncate().child(label))
        };
        let mut row = div()
            .id("claude-web-controls")
            .debug_selector(|| "claude-web-controls".into())
            .w_full()
            .min_h(px(36.))
            .max_h(px(160.))
            .overflow_y_scroll()
            .flex_shrink_0()
            .px_3()
            .py_1()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(content(0.08))
            .child(
                button(
                    "claude-web-model",
                    format!("Model · {label}"),
                    idle && model_available,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.controls["modelMenuAvailable"] == true {
                        this.control_action("open_model_menu", json!({}), cx);
                    }
                })),
            )
            .child(
                button(
                    "claude-web-thinking",
                    match thinking {
                        Some(true) => "Thinking · On",
                        Some(false) => "Thinking · Off",
                        None => "Thinking · Website controlled",
                    }
                    .into(),
                    idle && thinking_available,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(enabled) = thinking {
                        this.control_action("set_thinking", json!({"enabled":!enabled}), cx);
                    }
                })),
            )
            .child(
                icon_button("claude-web-downloads-toggle", "Saved downloads", "download")
                    .debug_selector(|| "claude-web-downloads-toggle".into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.downloads.open = !this.downloads.open;
                        cx.notify();
                    })),
            )
            .when(!self.queue.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(px(11.))
                        .text_color(content(0.55))
                        .child(format!("{} queued", self.queue.len())),
                )
            });
        if let Some(options) = self.controls["modelOptions"].as_array() {
            for (index, option) in options.iter().take(40).enumerate() {
                if let Some(model) = option
                    .as_str()
                    .filter(|s| !s.trim().is_empty() && s.len() <= 200)
                {
                    let selected = model.to_owned();
                    row = row.child(
                        crate::settings::widgets::secondary_button(
                            gpui::SharedString::from(format!("claude-web-model-option-{index}")),
                            model.to_owned(),
                            false,
                            !idle,
                        )
                        .max_w(px(300.))
                        .min_w_0()
                        .child(div().min_w_0().truncate().child(model.to_owned()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.control_action("select_model", json!({"model":selected}), cx)
                        })),
                    );
                }
            }
        }
        row.into_any_element()
    }
    fn response(
        &mut self,
        action: &'static str,
        result: Result<Value, String>,
        cx: &mut Context<Self>,
    ) {
        if let Ok(value) = &result
            && value["controls"].is_object()
        {
            self.controls = value["controls"].clone();
            self.remember_model();
        }
        let Some(active) = &self.active else {
            return;
        };
        let value = match result {
            Ok(value) => value,
            Err(error)
                if matches!(active.stage, Stage::Checking | Stage::Loading)
                    && active.started.elapsed() < LOAD_TIMEOUT =>
            {
                self.status = format!("Waiting for Claude Web: {error}");
                cx.notify();
                return;
            }
            Err(error) if action == "download_file" => {
                self.active.as_mut().unwrap().files.download_error(error);
                return;
            }
            Err(error) => {
                self.fail(error, cx);
                return;
            }
        };
        if action == "download_file" {
            self.active
                .as_mut()
                .unwrap()
                .files
                .download_response(&value);
            return;
        }
        if action == "prepare" {
            let active = self.active.as_mut().unwrap();
            if value["prepared"] != true {
                self.fail(
                    "Claude Web did not accept the draft. Nothing was submitted.".into(),
                    cx,
                );
                return;
            }
            active.baseline_assistants = value["assistantCount"].as_u64().unwrap_or(0);
            active.baseline_assistant_id =
                value["assistantId"].as_str().unwrap_or_default().to_owned();
            active.baseline_users = value["userCount"].as_u64().unwrap_or(0);
            active.stage = Stage::Submitting;
            return;
        }
        if action == "submit" {
            if value["submitted"] != true {
                self.fail("Claude Web did not confirm the send. Check the website before retrying; Monocode will not resend automatically.".into(), cx);
                return;
            }
            let active = self.active.as_mut().unwrap();
            active.stage = Stage::Receiving;
            let _ = active
                .call
                .events
                .send(Ok(vec![Event::Status("Claude is responding…".into())]));
            self.status = "Claude is responding…".into();
            cx.notify();
            return;
        }
        if value["challenge"] == true {
            self.fail(
                "Sign in to Claude Web to complete browser verification, then retry from Monocode."
                    .into(),
                cx,
            );
            return;
        }
        if value["loginRequired"] == true {
            self.fail(
                "Sign in to Claude Web using the Sign in button, then retry from Monocode.".into(),
                cx,
            );
            return;
        }
        if value["limit"] == true {
            let detail = value["alert"]
                .as_str()
                .unwrap_or("Claude Web has reached its usage limit");
            self.fail(format!("Usage limit reached: {detail}"), cx);
            return;
        }
        if !value["url"].is_string() {
            return;
        }
        let url = value["url"].as_str().unwrap();
        self.url = url.into();
        let active = self.active.as_mut().unwrap();
        if matches!(active.stage, Stage::Checking | Stage::Loading) {
            let url_matches = url == active.expected
                || (active.expected == START_URL
                    && (url.trim_end_matches('/') == "https://claude.ai/new"
                        || url.trim_end_matches('/') == "https://claude.ai"));
            if active.stage == Stage::Checking {
                if value["authenticated"] != true {
                    if active.started.elapsed() > LOAD_TIMEOUT {
                        self.fail(
                            "Sign in to Claude Web using the Sign in button, then retry from Monocode."
                                .into(),
                            cx,
                        );
                    } else {
                        self.status = "Waiting for Claude Web sign-in…".into();
                        cx.notify();
                    }
                    return;
                }
                if value["busy"] == true {
                    if active.started.elapsed() >= LOAD_TIMEOUT {
                        self.fail(
                            "The Claude Web account is still responding. This queued message was not sent."
                                .into(),
                            cx,
                        );
                    } else {
                        self.status = "Waiting for the Claude Web account to finish…".into();
                        cx.notify();
                    }
                    return;
                }
                if value["draft"] == true && !(url_matches && value["recoverableDraft"] == true) {
                    self.fail(
                        "The Claude Web window has an unsent draft or an active response. Finish it before sending from Monocode."
                            .into(),
                        cx,
                    );
                    return;
                }
                if !url_matches {
                    active.stage = Stage::Loading;
                    let expected = active.expected.clone();
                    if let Err(error) = self.page.update(cx, |page, _| page.navigate(&expected)) {
                        self.fail(error, cx);
                    }
                    self.status = "Opening conversation in Claude Web…".into();
                    cx.notify();
                    return;
                }
            }
            if !url_matches {
                if active.started.elapsed() > LOAD_TIMEOUT {
                    self.fail(
                        "Claude Web could not open this conversation (the thread may be deleted, expired, or unavailable). Check the website before sending."
                            .into(),
                        cx,
                    );
                } else {
                    self.status = "Opening conversation in Claude Web…".into();
                    cx.notify();
                }
                return;
            }
            if value["authenticated"] != true || value["editor"] != true {
                if active.started.elapsed() > LOAD_TIMEOUT {
                    self.fail(
                        "Claude Web's composer is not ready. Check the website before retrying."
                            .into(),
                        cx,
                    );
                } else {
                    self.status = "Waiting for Claude Web…".into();
                    cx.notify();
                }
                return;
            }
            if value["busy"] == true {
                if active.started.elapsed() >= LOAD_TIMEOUT {
                    self.fail(
                        "Claude is already responding in this account. Wait for that turn to finish."
                            .into(),
                        cx,
                    );
                } else {
                    self.status = "Waiting for the Claude Web account to finish…".into();
                    cx.notify();
                }
                return;
            }
            if value["draft"] == true && !(url_matches && value["recoverableDraft"] == true) {
                self.fail(
                    "The Claude Web window has an unsent draft or an active response. Finish it before sending from Monocode."
                        .into(),
                    cx,
                );
                return;
            }
            active.stage = Stage::Preparing;
            let input = json!({
                "nonce": active.nonce,
                "prompt": active.call.request.prompt,
                "files": active.call.uploads,
                "renderedPrompt": rendered_prompt(&active.call.request.prompt),
                "renderedInlinePrompt": rendered_inline_prompt(&active.call.request.prompt)
            });
            self.page.update(cx, |page, _| page.lock(true));
            self.issue("prepare", input, cx);
            return;
        }
        if active.stage == Stage::Submitting {
            if value["sendReady"] == true {
                let nonce = active.nonce.clone();
                self.issue("submit", json!({"nonce":nonce}), cx);
            } else if active.started.elapsed() > LOAD_TIMEOUT {
                self.fail("Claude Web's send control is not ready. The draft remains in the web window; nothing was submitted.".into(), cx);
            }
            return;
        }
        if active.stage != Stage::Receiving {
            return;
        }
        if active.bound.as_ref().is_some_and(|bound| bound != url) {
            self.fail("Claude Web navigated away from the active conversation. Check the website before retrying.".into(), cx);
            return;
        }
        let users = value["userCount"].as_u64().unwrap_or(0);
        let identity_user = value["userOwnership"] == "identity"
            && value["userId"].as_str().is_some_and(|id| !id.is_empty());
        if !identity_user && users > active.baseline_users.saturating_add(1) {
            self.fail("The Claude Web conversation received another user message. Check the website; this turn was not replayed.".into(),cx);
            return;
        }
        // Claude virtualizes earlier messages, so visible counts can stay flat
        // or shrink after a real response. Prefer its stable message identity.
        // A legacy snapshot without either identity retains the count guard.
        let new_assistant = match value["assistantId"].as_str().filter(|id| !id.is_empty()) {
            Some(id) => id != active.baseline_assistant_id,
            None if active.baseline_assistant_id.is_empty() => {
                value["assistantCount"].as_u64().unwrap_or(0) > active.baseline_assistants
            }
            None => false,
        };
        let new_reply =
            new_assistant && (identity_user || users == active.baseline_users.saturating_add(1));
        if new_reply && value["owned"] != true {
            let finished = value["complete"] == true && value["busy"] != true;
            let stalled = if finished {
                active
                    .unowned_since
                    .get_or_insert_with(Instant::now)
                    .elapsed()
                    >= UNOWNED_GRACE
            } else {
                active.unowned_since = None;
                false
            };
            if stalled {
                self.fail(
                    "Claude finished replying, but Monocode could not match your message on the page, so the reply was not imported. The reply is in the Claude Web window. Nothing was resent.".into(),
                    cx,
                );
                return;
            }
            if active.started.elapsed().as_secs() >= 10
                && active.started.elapsed().as_secs().is_multiple_of(10)
            {
                log::warn!(
                    "Claude Web reader waiting for user ownership: users={} baseline={}, new_assistant={}, busy={}, complete={}",
                    users,
                    active.baseline_users,
                    new_assistant,
                    value["busy"] == true,
                    value["complete"] == true
                );
            }
            // User/assistant nodes are committed separately. An incomplete
            // paint is not proof of a foreign reply; never bind or emit it.
            return;
        }
        if !new_reply {
            if active.started.elapsed().as_secs() >= 10
                && active.started.elapsed().as_secs().is_multiple_of(10)
            {
                log::warn!(
                    "Claude Web reader waiting for a new reply identity: users={} baseline={}, assistants={} baseline={}, user_identity={}, assistant_identity={}",
                    users,
                    active.baseline_users,
                    value["assistantCount"].as_u64().unwrap_or(0),
                    active.baseline_assistants,
                    identity_user,
                    value["assistantId"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty())
                );
            }
            return;
        }
        // Bind only after both the submitted user message and a new assistant
        // message are proven, never from an old visible response.
        if active.bound.is_none()
            && let Ok(binding) = transport::binding(&self.id, url)
        {
            active.bound = Some(url.into());
            let _ = active
                .call
                .events
                .send(Ok(vec![Event::SessionId(binding), Event::Ready]));
        }
        let mut activity = active.activity.reported_model(&value["controls"]);
        activity.extend(active.activity.update(&active.nonce, &value["activity"]));
        if !activity.is_empty() {
            let _ = active.call.events.send(Ok(activity));
        }
        // Claude may replace rendered nodes as it formats its answer. Buffer the
        // complete rendered candidate rather than assuming DOM text is append-only.
        let text = value["assistantMarkdown"]
            .as_str()
            .filter(|text| !text.trim().is_empty())
            .or_else(|| value["assistantText"].as_str())
            .unwrap_or("");
        if text != active.last_text {
            active.last_text = text.into();
            active.changed = Instant::now();
        }
        if value["complete"] == true
            && value["busy"] != true
            && !active.last_text.trim().is_empty()
            && active.bound.is_some()
            && active.changed.elapsed() >= SETTLE
        {
            if self.save_generated_files(&value, cx) {
                return;
            }
            let active = self.active.as_mut().unwrap();
            let texts: Vec<String> = value["tokenTexts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect();
            let usage_thread = active.bound.clone();
            let usage_nonce = active.nonce.clone();
            let mut events = vec![];
            if !texts.is_empty() {
                events.push(Event::Context {
                    used: Some(transport::estimate_tokens(&texts)),
                    window: None,
                });
            }
            events.extend([
                Event::BeginAssistant,
                Event::Text(format!("{}{}", active.last_text, active.files.summary)),
                Event::Done,
            ]);
            let _ = active.call.events.send(Ok(events));
            self.active = None;
            self.page.update(cx, |page, _| page.lock(false));
            self.status = "Ready".into();
            if let Some(thread) = usage_thread {
                self.observe_local_usage(thread, usage_nonce, cx);
            }
            cx.notify();
        }
    }
}
impl Drop for WebView {
    fn drop(&mut self) {
        self.clear_queue("Claude Web window closed");
        if let Some(active) = self.active.take() {
            active.call.cancel.store(true, Ordering::Relaxed);
            let _ = active
                .call
                .events
                .send(Err("Claude Web window closed".into()));
        }
    }
}
impl Render for WebView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let toolbar = div()
            .h(px(44.))
            .flex_shrink_0()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(content(0.08))
            .child(provider_icon("claude-web", 18.))
            .child(div().text_size(px(13.)).child("Claude Web"))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.55))
                    .truncate()
                    .child(self.label.clone()),
            )
            .child(div().flex_1())
            .child(
                icon_button("claude-web-background", "Run in background", "minus").on_click(
                    |_, window, _| {
                        #[cfg(all(target_os = "macos", not(test)))]
                        crate::traffic_lights::hide(window);
                        #[cfg(any(not(target_os = "macos"), test))]
                        window.minimize_window();
                    },
                ),
            )
            .child(
                icon_button("claude-web-reload", "Reload Claude Web", "refresh")
                    .when(self.active.is_some(), |d| d.opacity(0.35))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.active.is_none() {
                            this.page.read(cx).navigation("reload");
                        }
                    })),
            );
        let status = div()
            .id("claude-web-status")
            .role(Role::Status)
            .min_h(px(34.))
            .px_3()
            .py_2()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(content(0.08))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.))
                    .text_color(content(0.55))
                    .child(self.status.clone()),
            )
            .when(self.active.is_some(), |d| {
                d.child(
                    icon_button(
                        "claude-web-stop",
                        "Stop current Claude Web response",
                        "square",
                    )
                    .on_click(
                        cx.listener(|this, _, _, cx| this.cancel_current("Claude Web stopped", cx)),
                    ),
                )
            });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(background_base())
            .text_color(content(1.))
            .child(toolbar)
            .child(self.web_controls(cx))
            .child(self.usage_controls(cx))
            .children(self.downloads_view(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(self.page.clone()),
            )
            .child(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use monocode_core::{agent::Settings, provider::Request};
    use std::sync::{Arc, atomic::AtomicBool, mpsc};

    #[test]
    fn inline_context_rendering_preserves_block_markers() {
        let prompt = "<monocode_web_context>\n- Files: use ```file:src/main.rs or ```src/main.rs.\n- Commands: use ```bash blocks.\n</monocode_web_context>\n\nReply with CONNECTOR_OK";
        assert_eq!(
            rendered_inline_prompt(prompt),
            "<monocode_web_context> - Files: use file:src/main.rs or src/main.rs. - Commands: use ```bash blocks. </monocode_web_context> Reply with CONNECTOR_OK"
        );
    }
    const CHAT: &str = "https://claude.ai/chat/00000000-0000-4000-8000-000000000001";
    fn call(account: &str) -> (Call, mpsc::Receiver<Result<Vec<Event>, String>>) {
        let (events, receiver) = mpsc::channel();
        let settings = Settings {
            account: accounts::Profile {
                id: account.into(),
                root: None,
            },
            ..Settings::default()
        };
        (
            Call {
                uploads: Vec::new(),
                request: Request {
                    kind: Kind::ClaudeWeb,
                    binary: PathBuf::new(),
                    cwd: PathBuf::from("/fixture"),
                    prompt: "Inspect the prepared context".into(),
                    provider_id: None,
                    model: None,
                    settings,
                },
                cancel: Arc::new(AtomicBool::new(false)),
                events,
            },
            receiver,
        )
    }
    fn view(cx: &mut TestAppContext) -> Entity<WebView> {
        cx.update(|cx| {
            cx.new(|cx| {
                WebView::new(
                    accounts::DEFAULT.into(),
                    "Default account".into(),
                    std::env::temp_dir().join("monocode-claude-web-unit"),
                    Profile::default(),
                    cx,
                )
            })
        })
    }
    fn receiving(view: &mut WebView, call: Call) {
        view.active = Some(Active {
            call,
            nonce: "fixture-request".into(),
            stage: Stage::Receiving,
            expected: CHAT.into(),
            started: Instant::now(),
            pending: None,
            baseline_assistants: 2,
            baseline_assistant_id: String::new(),
            baseline_users: 2,
            last_text: String::new(),
            activity: activity::Activity::default(),
            changed: Instant::now(),
            unowned_since: None,
            bound: None,
            files: generated_files::Transfer::default(),
        });
    }
    fn status(text: &str, complete: bool) -> Value {
        json!({"url":CHAT,"authenticated":true,"editor":true,"busy":false,"assistantText":text,"assistantCount":3,"userCount":3,"complete":complete,"owned":true})
    }
    fn events(rx: &mpsc::Receiver<Result<Vec<Event>, String>>) -> Vec<Event> {
        rx.try_iter().flat_map(Result::unwrap).collect()
    }
    #[gpui::test]
    fn routine_account_hosts_are_hidden_and_unfocused_at_creation(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let options = account_window_options(cx, "Personal");
            assert!(!options.show, "sending must not open a website window");
            assert!(!options.focus, "sending must keep focus in Monocode chat");
            assert!(
                options.tabbing_identifier.is_none(),
                "a background account must not join the foreground window's native tabs"
            );
        });
    }
    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn explicit_account_open_reuses_the_background_host_and_alone_raises_it(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            let chat = cx
                .open_window(WindowOptions::default(), |_, cx| {
                    cx.new(|_| gpui::EmptyView)
                })
                .unwrap();
            chat.update(cx, |_, window, _| window.activate_window())
                .unwrap();
            cx.set_global(Hub {
                root: std::env::temp_dir().join(format!(
                    "monocode-claude-web-background-{}",
                    monocode_core::mono::new_id()
                )),
                windows: HashMap::new(),
            });
            let host = ensure_account(accounts::DEFAULT, cx).unwrap();
            assert_eq!(cx.active_window(), Some(chat.into()));
            assert_eq!(ensure_account(accounts::DEFAULT, cx).unwrap(), host);
            assert_eq!(cx.windows().len(), 2, "one host per account is retained");

            open_account(accounts::DEFAULT, cx).unwrap();
            assert_eq!(cx.active_window(), Some(host.into()));
            assert_eq!(cx.windows().len(), 2, "sign-in reuses the existing host");

            chat.update(cx, |_, window, _| window.activate_window())
                .unwrap();
            assert_eq!(ensure_account(accounts::DEFAULT, cx).unwrap(), host);
            assert_eq!(
                cx.active_window(),
                Some(chat.into()),
                "later routine turns must not raise a previously opened account window"
            );
        });
    }
    #[test]
    fn named_accounts_and_preview_copies_have_distinct_cookie_stores() {
        let account = "account-00000000-0000-4000-8000-000000000001";
        let first = account_directory(Path::new("/preview-one"), account).unwrap();
        let second = account_directory(Path::new("/preview-two"), account).unwrap();
        let default = account_directory(Path::new("/preview-one"), accounts::DEFAULT).unwrap();
        assert_ne!(
            browser::store_identity(&first, account),
            browser::store_identity(&second, account)
        );
        assert_ne!(
            browser::store_identity(&first, account),
            browser::store_identity(&default, accounts::DEFAULT)
        );
        assert!(account_directory(Path::new("/preview-one"), "../claude").is_err());
        assert!(account_directory(Path::new("/preview-one"), "account-../claude").is_err());
    }
    #[test]
    fn sign_in_popups_use_only_known_https_login_origins() {
        assert!(login_popup("https://accounts.google.com/o/oauth2/auth"));
        assert!(login_popup("https://claude.ai/login"));
        assert!(!login_popup(
            "https://accounts.google.com.evil.example/login"
        ));
        assert!(!login_popup("https://evil.example/?https://claude.ai/"));
        assert!(!login_popup("javascript:alert(1)"));
    }
    #[gpui::test]
    fn an_idle_page_without_completion_controls_does_not_finish_the_turn(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (call, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, call);
            view.response(
                "status",
                Ok(status("A partially painted response", false)),
                cx,
            );
            view.active.as_mut().unwrap().changed = Instant::now() - SETTLE;
            view.response(
                "status",
                Ok(status("A partially painted response", false)),
                cx,
            );
            assert!(
                view.active.is_some(),
                "the absence of a Stop button is not completion evidence"
            );
        });
        assert!(
            !events(&rx)
                .iter()
                .any(|e| matches!(e, Event::BeginAssistant | Event::Text(_) | Event::Done)),
            "an incomplete rendered response must stay buffered"
        );
        entity.update(cx, |view, cx| {
            view.response(
                "status",
                Ok(status("A partially painted response", true)),
                cx,
            )
        });
        assert!(events(&rx).contains(&Event::Done));
        assert!(entity.read_with(cx, |view, _| view.active.is_none()));
    }
    #[gpui::test]
    fn rendered_replacements_are_buffered_and_final_markdown_is_delivered_once(
        cx: &mut TestAppContext,
    ) {
        let entity = view(cx);
        let (call, rx) = call(accounts::DEFAULT);
        let markdown = "Use this:\n\n```rust\nfn main() {}\n```";
        entity.update(cx, |view, cx| {
            receiving(view, call);
            let mut first = status("A partial draft that will be replaced", false);
            first["busy"] = json!(true);
            view.response("status", Ok(first), cx);
            view.active.as_mut().unwrap().changed = Instant::now() - SETTLE;
            let mut replaced = status("Use this:\nfn main() {}", false);
            replaced["assistantMarkdown"] = json!(markdown);
            replaced["busy"] = json!(true);
            view.response("status", Ok(replaced.clone()), cx);
            let active = view.active.as_ref().unwrap();
            assert_eq!(active.last_text, markdown);
            assert!(active.changed.elapsed() < SETTLE);
            view.active.as_mut().unwrap().changed = Instant::now() - SETTLE;
            view.response("status", Ok(replaced.clone()), cx);
            assert!(view.active.is_some());
            assert!(
                !events(&rx)
                    .iter()
                    .any(|e| matches!(e, Event::BeginAssistant | Event::Text(_) | Event::Done))
            );
            replaced["busy"] = json!(false);
            replaced["complete"] = json!(true);
            view.response("status", Ok(replaced.clone()), cx);
            assert!(view.active.is_none());
            // A late page callback cannot append or duplicate a completed answer.
            view.response("status", Ok(replaced), cx);
        });
        assert_eq!(
            events(&rx),
            vec![
                Event::BeginAssistant,
                Event::Text(markdown.into()),
                Event::Done
            ]
        );
    }
    #[gpui::test]
    fn invalid_optional_usage_never_delays_or_discards_the_owned_answer(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (call, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, call);
            let mut result = status("The visible website answer", true);
            result["tokenMessages"] = json!({"invalid":"optional metadata"});
            view.response("status", Ok(result.clone()), cx);
            events(&rx);
            view.active.as_mut().unwrap().changed = Instant::now() - SETTLE;
            view.response("status", Ok(result), cx);
            assert!(view.active.is_none());
        });
        // Delivery is already complete before the separate meter's queued
        // callback runs (the fixture has no mounted website for that callback).
        let delivered = events(&rx);
        assert!(
            delivered
                .iter()
                .any(|e| matches!(e, Event::Text(text) if text == "The visible website answer"))
        );
        assert_eq!(
            delivered
                .iter()
                .filter(|e| matches!(e, Event::Done))
                .count(),
            1
        );
        cx.run_until_parked();
        assert!(rx.try_recv().is_err());
    }

    #[gpui::test]
    fn a_cancelled_request_never_starts_the_account(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (call, rx) = call(accounts::DEFAULT);
        call.cancel.store(true, Ordering::Relaxed);
        entity.update(cx, |view, cx| {
            view.begin(call, cx);
            assert!(view.active.is_none());
            assert_eq!(view.url, START_URL);
        });
        assert!(rx.try_recv().unwrap().unwrap_err().contains("cancelled"));
        assert!(rx.try_recv().is_err());
    }
    #[gpui::test]
    fn old_messages_and_different_accounts_cannot_supply_a_reply(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (wrong_account, wrong_rx) = call("account-00000000-0000-4000-8000-000000000002");
        entity.update(cx, |view, cx| view.begin(wrong_account, cx));
        assert!(
            wrong_rx
                .try_recv()
                .unwrap()
                .unwrap_err()
                .contains("account changed")
        );
        let (call, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, call);
            let mut old = status("An old assistant response", true);
            old["assistantCount"] = json!(2);
            old["userCount"] = json!(2);
            view.response("status", Ok(old), cx);
            assert!(view.active.is_some());
            assert!(view.active.as_ref().unwrap().last_text.is_empty());
        });
        assert!(
            !events(&rx)
                .iter()
                .any(|e| matches!(e, Event::Text(_) | Event::Done))
        );
    }
    #[gpui::test]
    fn queued_turns_wait_without_replacing_active_or_changing_accounts(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (first, _) = call(accounts::DEFAULT);
        let (second, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, first);
            view.begin(second, cx);
            assert_eq!(view.active.as_ref().unwrap().nonce, "fixture-request");
            assert_eq!(view.queue.len(), 1);
            view.advance_queue(cx);
            assert_eq!(view.queue.len(), 1);
            view.active = None;
            view.advance_queue(cx);
            assert!(view.queue.is_empty());
            assert!(view.active.as_ref().unwrap().stage == Stage::Checking);
            assert_eq!(view.active.as_ref().unwrap().expected, START_URL);
        });
        assert!(
            events(&rx)
                .iter()
                .any(|event| matches!(event,Event::Status(s) if s.contains("Queued")))
        );
    }
    #[gpui::test]
    fn cancelled_and_failed_queued_messages_never_submit(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (first, _) = call(accounts::DEFAULT);
        let (second, rx) = call(accounts::DEFAULT);
        let cancel = second.cancel.clone();
        entity.update(cx, |view, cx| {
            receiving(view, first);
            view.begin(second, cx);
            cancel.store(true, Ordering::Release);
            view.advance_queue(cx);
            assert!(view.queue.is_empty());
            assert!(view.active.is_some());
        });
        assert!(rx.try_iter().any(|value| value.is_err()));
        let (third, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            view.begin(third, cx);
            assert_eq!(view.queue.len(), 1);
            view.fail("Uncertain send".into(), cx);
            assert!(view.queue.is_empty());
            assert!(view.active.is_none());
        });
        assert!(rx.try_iter().any(|value| value.is_err()));
    }

    #[gpui::test]
    fn stopping_one_conversation_keeps_other_account_turns_queued(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (first, _) = call(accounts::DEFAULT);
        let (next, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, first);
            view.begin(next, cx);
            view.cancel_current("Stopped current conversation", cx);
            assert_eq!(view.queue.len(), 1);
            assert!(view.active.is_none());
            view.advance_queue(cx);
            assert!(view.active.is_some());
            assert!(view.queue.is_empty());
            assert!(
                !view
                    .active
                    .as_ref()
                    .unwrap()
                    .call
                    .cancel
                    .load(Ordering::Acquire)
            );
        });
        assert!(!rx.try_iter().any(|value| value.is_err()));
    }

    #[gpui::test]
    fn observed_model_thinking_and_download_controls_fit_the_account_window(
        cx: &mut TestAppContext,
    ) {
        let entity = view(cx);
        entity.update(cx,|view,_|{
            view.controls=json!({"modelLabel":"Observed Sonnet","modelMenuAvailable":true,"thinkingAvailable":true,"thinkingEnabled":false,"modelOptions":["Observed Sonnet","Observed Opus"]});
            view.downloads.open=true;
        });
        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(gpui::Bounds::new(
                        gpui::point(px(0.), px(0.)),
                        size(px(480.), px(500.)),
                    ))),
                    ..Default::default()
                },
                |_, _| entity.clone(),
            )
            .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        let controls = visual.debug_bounds("claude-web-controls").unwrap();
        assert!(controls.left() >= px(0.) && controls.right() <= px(480.));
        assert!(controls.size.height >= px(36.));
        let toggle = visual
            .debug_bounds("claude-web-downloads-toggle")
            .unwrap()
            .center();
        visual.simulate_click(toggle, Default::default());
        visual.run_until_parked();
        assert!(!entity.read_with(visual, |view, _| view.downloads.open));
    }
    #[gpui::test]
    fn visible_activity_and_answer_are_delivered_as_separate_events(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (call, rx) = call(accounts::DEFAULT);
        entity.update(cx,|view,cx|{
            receiving(view,call);
            let mut snapshot=status("Final answer",false);snapshot["busy"]=json!(true);
            snapshot["controls"]=json!({"modelLabel":"Observed model"});
            snapshot["activity"]=json!([{"id":"thinking","kind":"thinking","state":"completed","text":"Visible reasoning"},{"id":"search","kind":"tool","state":"running","name":"Search","text":"Looking up docs"}]);
            view.response("status",Ok(snapshot.clone()),cx);
            snapshot["activity"][1]["state"]=json!("completed");snapshot["activity"][1]["text"]=json!("One result");
            snapshot["busy"]=json!(false);snapshot["complete"]=json!(true);
            view.active.as_mut().unwrap().changed=Instant::now()-SETTLE;
            view.response("status",Ok(snapshot),cx);
            assert!(view.active.is_none());
        });
        let delivered = events(&rx);
        assert_eq!(
            delivered
                .iter()
                .filter(|e| matches!(e, Event::Reasoning(_)))
                .count(),
            1
        );
        assert_eq!(
            delivered
                .iter()
                .filter(|e| matches!(e, Event::Model(_)))
                .count(),
            1
        );
        assert_eq!(
            delivered
                .iter()
                .filter(|e| matches!(e, Event::Tool(_)))
                .count(),
            2
        );
        assert_eq!(
            delivered
                .iter()
                .filter(|e| matches!(e,Event::Text(t) if t=="Final answer"))
                .count(),
            1
        );
        assert!(delivered.iter().any(|e|matches!(e,Event::Tool(t) if t.state==monocode_core::tool::ToolState::Completed && t.output=="One result")));
    }

    #[gpui::test]
    fn failed_owned_draft_can_retry_only_on_its_existing_thread(cx: &mut TestAppContext) {
        for (recoverable, same_thread) in [(true, true), (false, true), (true, false)] {
            let entity = view(cx);
            let (call, _) = call(accounts::DEFAULT);
            entity.update(cx, |view, cx| {
                receiving(view, call);
                let active = view.active.as_mut().unwrap();
                active.stage = Stage::Checking;
                if !same_thread {
                    active.expected = START_URL.into();
                }
                let mut snapshot = status("", false);
                snapshot["draft"] = json!(true);
                snapshot["recoverableDraft"] = json!(recoverable);
                view.response("status", Ok(snapshot), cx);
                if recoverable && same_thread {
                    assert_eq!(view.active.as_ref().unwrap().stage, Stage::Preparing);
                } else {
                    assert!(
                        view.active.is_none(),
                        "human drafts and other threads stay untouched"
                    );
                }
            });
        }
    }

    #[gpui::test]
    fn prepared_assistant_identity_is_retained_for_the_submitted_turn(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (call, _) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, call);
            view.active.as_mut().unwrap().stage = Stage::Preparing;
            view.response("prepare", Ok(json!({"prepared":true,"assistantCount":2,"userCount":1,"assistantId":"previous-assistant"})), cx);
            let active = view.active.as_ref().unwrap();
            assert_eq!(active.baseline_assistant_id, "previous-assistant");
            assert_eq!(active.baseline_assistants, 2);
            assert_eq!(active.baseline_users, 1);
            assert!(active.stage == Stage::Submitting);
        });
    }

    #[gpui::test]
    fn owned_message_id_completes_even_when_visible_message_counts_do_not_grow(
        cx: &mut TestAppContext,
    ) {
        let markdown = format!(
            "# Research findings\n\n{}",
            "Visible result — café 日本語.\n\n".repeat(64)
        );
        for (assistants, users) in [(2, 3), (2, 2), (1, 1), (1, 4)] {
            let entity = view(cx);
            let (call, rx) = call(accounts::DEFAULT);
            entity.update(cx, |view, cx| {
                receiving(view, call);
                view.active.as_mut().unwrap().baseline_assistant_id = "previous-assistant".into();
                let mut snapshot = status("Plain answer", true);
                snapshot["assistantCount"] = json!(assistants);
                snapshot["userCount"] = json!(users);
                snapshot["assistantId"] = json!("new-assistant");
                snapshot["userId"] = json!("submitted-user");
                snapshot["userOwnership"] = json!("identity");
                snapshot["assistantMarkdown"] = json!(markdown);
                view.response("status", Ok(snapshot.clone()), cx);
                let active = view.active.as_mut().unwrap();
                assert_eq!(active.last_text, markdown);
                active.changed = Instant::now() - SETTLE;
                view.response("status", Ok(snapshot), cx);
                assert!(view.active.is_none());
            });
            let delivered = events(&rx);
            assert_eq!(
                delivered
                    .iter()
                    .filter(|event| matches!(event, Event::SessionId(_)))
                    .count(),
                1
            );
            assert_eq!(
                delivered
                    .iter()
                    .filter(|event| matches!(event, Event::Text(text) if text == &markdown))
                    .count(),
                1
            );
            assert_eq!(
                delivered
                    .iter()
                    .filter(|event| matches!(event, Event::Done))
                    .count(),
                1
            );
        }
    }

    #[gpui::test]
    fn unowned_or_previous_assistant_ids_never_bind_or_emit_a_reply(cx: &mut TestAppContext) {
        for (owned, assistant) in [
            (false, "new-assistant"),
            (true, "previous-assistant"),
            (true, ""),
        ] {
            let entity = view(cx);
            let (call, rx) = call(accounts::DEFAULT);
            entity.update(cx, |view, cx| {
                receiving(view, call);
                view.active.as_mut().unwrap().baseline_assistant_id = "previous-assistant".into();
                let mut snapshot = status("Unrelated answer", true);
                snapshot["owned"] = json!(owned);
                snapshot["assistantId"] = json!(assistant);
                snapshot["userId"] = json!("submitted-user");
                snapshot["userOwnership"] = json!("identity");
                view.response("status", Ok(snapshot), cx);
                if let Some(active) = &view.active {
                    assert!(active.last_text.is_empty() && active.bound.is_none());
                }
            });
            assert!(
                !rx.try_iter()
                    .filter_map(Result::ok)
                    .flatten()
                    .any(|event| matches!(
                        event,
                        Event::SessionId(_) | Event::Ready | Event::Text(_) | Event::Done
                    ))
            );
        }
    }

    #[gpui::test]
    fn incomplete_user_paint_can_become_an_owned_reply_without_replaying(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (call, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, call);
            let mut snapshot = status("Complete reply", true);
            snapshot["owned"] = json!(false);
            view.response("status", Ok(snapshot.clone()), cx);
            assert!(view.active.is_some());
            assert!(view.active.as_ref().unwrap().last_text.is_empty());
            snapshot["owned"] = json!(true);
            view.response("status", Ok(snapshot.clone()), cx);
            view.active.as_mut().unwrap().changed = Instant::now() - SETTLE;
            view.response("status", Ok(snapshot), cx);
            assert!(view.active.is_none());
        });
        let delivered = events(&rx);
        assert_eq!(
            delivered
                .iter()
                .filter(|event| matches!(event, Event::Text(text) if text == "Complete reply"))
                .count(),
            1
        );
        assert_eq!(
            delivered
                .iter()
                .filter(|event| matches!(event, Event::Done))
                .count(),
            1
        );
    }

    #[gpui::test]
    fn an_unowned_response_never_binds_the_local_conversation(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (call, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, call);
            let mut v = status("Unrelated answer", true);
            v["owned"] = json!(false);
            v["controls"] = json!({"modelLabel":"Unrelated model"});
            v["activity"] = json!([
                {"id":"thinking","kind":"thinking","state":"completed","text":"Unrelated reasoning"},
                {"id":"tool","kind":"tool","state":"completed","text":"Unrelated tool output"}
            ]);
            view.response("status", Ok(v), cx);
            assert!(view.active.is_some());
        });
        for event in rx.try_iter().filter_map(Result::ok).flatten() {
            assert!(!matches!(
                event,
                Event::SessionId(_)
                    | Event::Ready
                    | Event::Model(_)
                    | Event::Reasoning(_)
                    | Event::Tool(_)
                    | Event::Text(_)
                    | Event::Done
            ));
        }
    }
    #[gpui::test]
    fn a_finished_reply_that_stays_unmatched_fails_clearly_instead_of_waiting(
        cx: &mut TestAppContext,
    ) {
        let entity = view(cx);
        let (call, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, call);
            let mut v = status("Finished answer", true);
            v["owned"] = json!(false);
            view.response("status", Ok(v.clone()), cx);
            assert!(view.active.is_some(), "the grace period has not elapsed");
            view.active.as_mut().unwrap().unowned_since =
                Some(Instant::now() - UNOWNED_GRACE - Duration::from_secs(1));
            view.response("status", Ok(v), cx);
            assert!(view.active.is_none());
        });
        let results: Vec<_> = rx.try_iter().collect();
        assert!(
            results.iter().any(|r| r
                .as_ref()
                .err()
                .is_some_and(|e| e.contains("could not match your message")
                    && e.contains("Nothing was resent"))),
            "{results:?}"
        );
        for event in results.into_iter().filter_map(Result::ok).flatten() {
            assert!(!matches!(event, Event::Text(_) | Event::Done));
        }
    }
    #[gpui::test]
    fn navigates_to_expected_conversation_without_instant_failure(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (mut call, _rx) = call(accounts::DEFAULT);
        call.request.provider_id = Some(
            monocode_core::provider::claude_web::binding(
                accounts::DEFAULT,
                "https://claude.ai/chat/00000000-0000-4000-8000-000000000001",
            )
            .unwrap(),
        );
        entity.update(cx, |view, cx| {
            view.begin(call, cx);
            assert!(view.active.is_some());
            let active = view.active.as_ref().unwrap();
            assert_eq!(active.stage, Stage::Checking);
            assert_eq!(active.expected, CHAT);

            let mut s1 = status("", false);
            s1["url"] = json!(START_URL);
            view.response("status", Ok(s1), cx);

            let active = view.active.as_ref().unwrap();
            assert_eq!(active.stage, Stage::Loading);

            let mut s2 = status("", false);
            s2["url"] = json!(START_URL);
            view.response("status", Ok(s2), cx);
            assert_eq!(view.active.as_ref().unwrap().stage, Stage::Loading);

            let s3 = status("", false);
            view.response("status", Ok(s3), cx);
            assert_eq!(view.active.as_ref().unwrap().stage, Stage::Preparing);
        });
    }

    #[gpui::test]
    fn dead_thread_timeout_produces_explicit_prompt(cx: &mut TestAppContext) {
        let entity = view(cx);
        let (mut call, rx) = call(accounts::DEFAULT);
        call.request.provider_id = Some(
            monocode_core::provider::claude_web::binding(
                accounts::DEFAULT,
                "https://claude.ai/chat/00000000-0000-4000-8000-000000000001",
            )
            .unwrap(),
        );
        entity.update(cx, |view, cx| {
            view.begin(call, cx);
            view.active.as_mut().unwrap().started =
                Instant::now() - (LOAD_TIMEOUT + Duration::from_secs(1));
            view.active.as_mut().unwrap().stage = Stage::Loading;

            let mut s = status("", false);
            s["url"] = json!(START_URL);
            view.response("status", Ok(s), cx);
            assert!(view.active.is_none());
        });
        let err = rx
            .try_iter()
            .find_map(|r| r.err())
            .expect("expected error event");
        assert!(err.contains("Claude Web could not open this conversation"));
    }
    #[gpui::test]
    fn generated_file_handoff_delays_done_and_failure_preserves_the_answer(
        cx: &mut TestAppContext,
    ) {
        let entity = view(cx);
        let (call, rx) = call(accounts::DEFAULT);
        entity.update(cx, |view, cx| {
            receiving(view, call);
            let mut snapshot = status("Here is your report", true);
            snapshot["generatedFileCount"] = json!(1);
            snapshot["assistantId"] = json!("answer");
            view.response("status", Ok(snapshot.clone()), cx);
            view.active.as_mut().unwrap().changed = Instant::now() - SETTLE;
            view.response("status", Ok(snapshot.clone()), cx);
            assert!(view.active.is_some());
            assert!(view.active.as_ref().unwrap().files.waiting.is_some());
            // A failed download must still deliver the response with an honest notice.
            view.response(
                "download_file",
                Err("Website download unavailable".into()),
                cx,
            );
            view.response("status", Ok(snapshot), cx);
            assert!(view.active.is_none());
        });
        let events = rx.try_iter().flat_map(Result::unwrap).collect::<Vec<_>>();
        assert_eq!(
            events.iter().filter(|e| matches!(e, Event::Done)).count(),
            1
        );
        assert!(events.iter().any(|e| matches!(e, Event::Text(text) if text.contains("Here is your report") && text.contains("File could not be saved"))));
    }
    #[gpui::test]
    fn completed_download_event_exports_actual_bytes_to_the_requesting_project(
        cx: &mut TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "claude-file-event-{}",
            monocode_core::mono::new_id()
        ));
        let staging = root.join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let source = staging.join(format!("{}-test-file.md", monocode_core::mono::new_id()));
        std::fs::write(&source, b"# Actual downloaded bytes").unwrap();
        let entity = view(cx);
        let (mut call, _rx) = call(accounts::DEFAULT);
        call.request.cwd = root.clone();
        entity.update(cx, |view, cx| {
            receiving(view, call);
            view.downloads = downloads::Downloads::new(staging);
            let active = view.active.as_mut().unwrap();
            active.bound = Some(CHAT.into());
            active.files.waiting = Some(Instant::now());
            view.generated_download(99, &source, "Downloading", cx);
            view.generated_download(99, Path::new(""), "Complete", cx);
        });
        cx.run_until_parked();
        let target = root
            .join("Claude Files")
            .join(CHAT.rsplit('/').next().unwrap())
            .join("test-file.md");
        assert_eq!(std::fs::read(target).unwrap(), b"# Actual downloaded bytes");
        entity.read_with(cx, |view, _| {
            let files = &view.active.as_ref().unwrap().files;
            assert!(files.waiting.is_none());
            assert!(files.summary.contains("Saved file: [test-file.md]"));
        });
        let _ = std::fs::remove_dir_all(root);
    }
}
