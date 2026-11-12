//! A normal Qwen website window for each explicitly selected account. The
//! adapter acts only on chat.qwen.ai; login remains an ordinary human interaction.

#[allow(clippy::duplicate_mod)]
#[path = "claude_web/activity.rs"]
mod activity;
#[cfg(all(feature = "ui-audit", target_os = "macos"))]
mod audit;
#[allow(clippy::duplicate_mod)]
#[path = "claude_web/downloads.rs"]
mod downloads;
mod generated_files;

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
        qwen_web::{self as transport, Call},
    },
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const START_URL: &str = "https://chat.qwen.ai/";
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

// Qwen also renders user messages as paragraphs with inline Markdown only.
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
                        "Qwen Web request was cancelled before it started".into(),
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
                                "Qwen Web window closed before the request started".into(),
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
                    "Wait for Qwen to finish before changing models or thinking.".into(),
                ));
                return;
            }
            view.page.read(cx).qwen(action, &input, move |result| {
                let _ = send.try_send(result);
            });
        })
        .map_err(|e| e.to_string())?;
    Ok(receive)
}

fn account_directory(root: &Path, id: &str) -> Result<PathBuf, String> {
    if id != accounts::DEFAULT && uuid_id(id.strip_prefix("account-").unwrap_or(id)).is_none() {
        return Err("Invalid Qwen Web account identity".into());
    }
    Ok(root.join("provider-accounts").join("qwen-web").join(id))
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
        "https://chat.qwen.ai/",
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
            title: Some(format!("Qwen Web - {label}").into()),
            ..Default::default()
        }),
        window_background: window_backdrop(!is_light()),
        app_id: Some("dev.usemono.gpui.qwen-web".into()),
        ..Default::default()
    }
}
fn ensure_account(id: &str, cx: &mut App) -> Result<WindowHandle<WebView>, String> {
    #[cfg(not(target_os = "macos"))]
    return Err("Qwen Web currently requires macOS".into());
    #[cfg(target_os = "macos")]
    {
        let hub = cx
            .try_global::<Hub>()
            .ok_or("Qwen Web is not initialized")?;
        let existing = hub.windows.get(id).copied();
        let directory = account_directory(&hub.root, id)?;
        let account = crate::accounts::get(cx).map(|center| {
            center
                .read(cx)
                .book
                .list(Kind::QwenWeb)
                .into_iter()
                .find(|a| a.id == id)
        });
        if id != accounts::DEFAULT && matches!(account, Some(None)) {
            return Err(
                "This Qwen Web account was removed. Select another account before sending.".into(),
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
                "Qwen Web account".into()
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
                    // Stay ordered in but invisible: WebKit stops animation
                    // frames in a window that is off screen, and Qwen draws
                    // its message list on them.
                    #[cfg(not(test))]
                    crate::traffic_lights::conceal_host(window);
                    #[cfg(test)]
                    window.minimize_window();
                    false
                });
                view
            })
            .map_err(|e| e.to_string())?;
        #[cfg(not(test))]
        let _ = window.update(cx, |_, window, _| {
            crate::traffic_lights::conceal_host(window)
        });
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
        .update(cx, |_, window, _| {
            #[cfg(not(test))]
            crate::traffic_lights::reveal_host(window);
            window.activate_window()
        })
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
            view.cancel("Qwen Web account stopped", cx)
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
        reply(Err("Qwen Web is not initialized".into()));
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
            "Qwen Web login cleanup must run on the main thread".into()
        ));
        return;
    };
    let identity = browser::store_identity(directory, profile);
    let Some(uuid) = NSUUID::initWithUUIDString(NSUUID::alloc(), &NSString::from_str(&identity))
    else {
        reply(Err("Invalid Qwen Web storage identity".into()));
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
    reply(Err("Qwen Web currently requires macOS".into()));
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
        // Opt-in developer verification can reuse the already-granted browser
        // login without copying or inspecting website credentials. Production
        // accounts always keep their own provider-specific WebKit store.
        #[cfg(all(feature = "ui-audit", target_os = "macos"))]
        let (directory, profile) = std::env::var_os("MONOCODE_QWEN_AUDIT_BROWSER_DIRECTORY")
            .map(PathBuf::from)
            .and_then(|path| {
                browser::load(&path)
                    .ok()
                    .and_then(|profiles| profiles.into_iter().next())
                    .map(|profile| (path, profile))
            })
            .unwrap_or((directory, profile));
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
            status: "Use Qwen as a guest, or sign in here to keep website conversations.".into(),
            active: None,
            queue: VecDeque::new(),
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
                "Qwen Web request was cancelled before it started".into()
            ));
            return;
        }
        if call.request.settings.account.id != self.id {
            let _ = call.events.send(Err(
                "Qwen Web account changed before the request started".into()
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
                let _=call.events.send(Err("This Qwen Web account has 32 waiting turns. This message was not sent; keep it in the conversation queue.".into()));
                return;
            }
            if call
                .events
                .send(Ok(vec![Event::Status(
                    "Queued for this Qwen Web account…".into(),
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
                    "Queued Qwen Web request was cancelled before sending".into(),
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
                "Qwen Web request was cancelled before it started".into()
            ));
            return;
        }
        if call.request.settings.account.id != self.id {
            let _ = call.events.send(Err(
                "Qwen Web account changed before the request started".into()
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
            .send(Ok(vec![Event::Status("Connecting to Qwen…".into())]));
        self.status = "Connecting to Qwen…".into();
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
            activity: activity::Activity::for_provider("qwen-web", "Qwen Web"),
            changed: Instant::now(),
            unowned_since: None,
            bound: None,
            files: generated_files::Transfer::default(),
        });
        cx.notify();
    }
    fn cancel(&mut self, reason: &str, cx: &mut Context<Self>) {
        self.clear_queue(reason);
        self.cancel_current(reason, cx);
    }
    fn cancel_current(&mut self, reason: &str, cx: &mut Context<Self>) {
        if let Some(active) = self.active.take() {
            active.call.cancel.store(true, Ordering::Relaxed);
            // Stop only our submitted turn on its original thread. A subsequent
            // manual navigation cannot make Stop act on an unrelated chat.
            if matches!(active.stage, Stage::Submitting | Stage::Receiving) {
                self.page.read(cx).qwen(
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
        self.clear_queue("The preceding Qwen Web turn did not complete; retry explicitly");
        if let Some(active) = self.active.take() {
            if matches!(active.stage, Stage::Submitting | Stage::Receiving) {
                self.page.read(cx).qwen(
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
        self.advance_queue(cx);
        let Some(active) = &self.active else {
            if self.last_control_check.elapsed() >= Duration::from_secs(1) {
                self.control_action("status", json!({}), cx);
            }
            return;
        };
        if active.call.cancel.load(Ordering::Relaxed) {
            self.cancel_current("Qwen Web stopped", cx);
            return;
        }
        if active.started.elapsed() > TURN_TIMEOUT {
            self.cancel("Qwen Web did not finish within ten minutes. Check the website before retrying; the message may already have been sent.", cx);
            return;
        }
        if let Some(pending) = active.pending {
            if pending.elapsed() > Duration::from_secs(15) {
                self.fail("Qwen Web did not answer the page check. Check the website before retrying; Monocode will not resend automatically.".into(), cx);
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
        self.page.read(cx).qwen(action, &input, move |result| {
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
        self.page.read(cx).qwen(action,&input,move |result| {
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
            .id("qwen-web-controls")
            .debug_selector(|| "qwen-web-controls".into())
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
                    "qwen-web-model",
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
                    "qwen-web-thinking",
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
                icon_button("qwen-web-downloads-toggle", "Saved downloads", "download")
                    .debug_selector(|| "qwen-web-downloads-toggle".into())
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
                            gpui::SharedString::from(format!("qwen-web-model-option-{index}")),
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
                self.status = format!("Waiting for Qwen Web: {error}");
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
                    "Qwen Web did not accept the draft. Nothing was submitted.".into(),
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
                self.fail("Qwen Web did not confirm the send. Check the website before retrying; Monocode will not resend automatically.".into(), cx);
                return;
            }
            let active = self.active.as_mut().unwrap();
            active.stage = Stage::Receiving;
            let _ = active
                .call
                .events
                .send(Ok(vec![Event::Status("Qwen is responding…".into())]));
            self.status = "Qwen is responding…".into();
            cx.notify();
            return;
        }
        if value["challenge"] == true {
            self.fail(
                "Sign in to Qwen Web to complete browser verification, then retry from Monocode."
                    .into(),
                cx,
            );
            return;
        }
        if value["loginRequired"] == true {
            self.fail(
                "Sign in to Qwen Web using the Sign in button, then retry from Monocode.".into(),
                cx,
            );
            return;
        }
        if value["limit"] == true {
            let detail = value["alert"]
                .as_str()
                .unwrap_or("Qwen Web has reached its usage limit");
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
                    && (url.trim_end_matches('/') == "https://chat.qwen.ai/"
                        || url.trim_end_matches('/') == "https://chat.qwen.ai"));
            if active.stage == Stage::Checking {
                if value["authenticated"] != true {
                    if active.started.elapsed() > LOAD_TIMEOUT {
                        self.fail(
                            "Sign in to Qwen Web using the Sign in button, then retry from Monocode."
                                .into(),
                            cx,
                        );
                    } else {
                        self.status = "Waiting for Qwen Web sign-in…".into();
                        cx.notify();
                    }
                    return;
                }
                if value["busy"] == true {
                    if active.started.elapsed() >= LOAD_TIMEOUT {
                        self.fail(
                            "The Qwen Web account is still responding. This queued message was not sent."
                                .into(),
                            cx,
                        );
                    } else {
                        self.status = "Waiting for the Qwen Web account to finish…".into();
                        cx.notify();
                    }
                    return;
                }
                if value["draft"] == true && !(url_matches && value["recoverableDraft"] == true) {
                    self.fail(
                        "The Qwen Web window has an unsent draft or an active response. Finish it before sending from Monocode."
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
                    self.status = "Opening conversation in Qwen Web…".into();
                    cx.notify();
                    return;
                }
            }
            if !url_matches {
                if active.started.elapsed() > LOAD_TIMEOUT {
                    self.fail(
                        "Qwen Web could not open this conversation (the thread may be deleted, expired, or unavailable). Check the website before sending."
                            .into(),
                        cx,
                    );
                } else {
                    self.status = "Opening conversation in Qwen Web…".into();
                    cx.notify();
                }
                return;
            }
            if value["authenticated"] != true || value["editor"] != true {
                if active.started.elapsed() > LOAD_TIMEOUT {
                    self.fail(
                        "Qwen Web's composer is not ready. Check the website before retrying."
                            .into(),
                        cx,
                    );
                } else {
                    self.status = "Waiting for Qwen Web…".into();
                    cx.notify();
                }
                return;
            }
            if value["busy"] == true {
                if active.started.elapsed() >= LOAD_TIMEOUT {
                    self.fail(
                        "Qwen is already responding in this account. Wait for that turn to finish."
                            .into(),
                        cx,
                    );
                } else {
                    self.status = "Waiting for the Qwen Web account to finish…".into();
                    cx.notify();
                }
                return;
            }
            if value["draft"] == true && !(url_matches && value["recoverableDraft"] == true) {
                self.fail(
                    "The Qwen Web window has an unsent draft or an active response. Finish it before sending from Monocode."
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
                self.fail("Qwen Web's send control is not ready. The draft remains in the web window; nothing was submitted.".into(), cx);
            }
            return;
        }
        if active.stage != Stage::Receiving {
            return;
        }
        if active.bound.as_ref().is_some_and(|bound| bound != url) {
            self.fail("Qwen Web navigated away from the active conversation. Check the website before retrying.".into(), cx);
            return;
        }
        let users = value["userCount"].as_u64().unwrap_or(0);
        let identity_user = value["userOwnership"] == "identity"
            && value["userId"].as_str().is_some_and(|id| !id.is_empty());
        if !identity_user && users > active.baseline_users.saturating_add(1) {
            self.fail("The Qwen Web conversation received another user message. Check the website; this turn was not replayed.".into(),cx);
            return;
        }
        // Qwen virtualizes earlier messages, so visible counts can stay flat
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
                    "Qwen finished replying, but Monocode could not match your message on the page, so the reply was not imported. The reply is in the Qwen Web window. Nothing was resent.".into(),
                    cx,
                );
                return;
            }
            if active.started.elapsed().as_secs() >= 10
                && active.started.elapsed().as_secs().is_multiple_of(10)
            {
                log::warn!(
                    "Qwen Web reader waiting for user ownership: users={} baseline={}, new_assistant={}, busy={}, complete={}",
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
                    "Qwen Web reader waiting for a new reply identity: users={} baseline={}, assistants={} baseline={}, user_identity={}, assistant_identity={}",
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
        // Guest replies are real but their /c/guest URL is not a durable binding.
        // Keep native history and start each later turn with its explicit context
        // handoff; never persist a guest URL as a reopenable website thread.
        if active.bound.is_none() && url == "https://chat.qwen.ai/c/guest" && value["guest"] == true
        {
            active.bound = Some(url.into());
            let _ = active.call.events.send(Ok(vec![Event::Ready]));
        }
        let mut activity = active.activity.reported_model(&value["controls"]);
        activity.extend(active.activity.update(&active.nonce, &value["activity"]));
        if !activity.is_empty() {
            let _ = active.call.events.send(Ok(activity));
        }
        // Qwen may replace rendered nodes as it formats its answer. Buffer the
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
            cx.notify();
        }
    }
}
impl Drop for WebView {
    fn drop(&mut self) {
        self.clear_queue("Qwen Web window closed");
        if let Some(active) = self.active.take() {
            active.call.cancel.store(true, Ordering::Relaxed);
            let _ = active
                .call
                .events
                .send(Err("Qwen Web window closed".into()));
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
            .child(provider_icon("qwen-web", 18.))
            .child(div().text_size(px(13.)).child("Qwen Web"))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.55))
                    .truncate()
                    .child(self.label.clone()),
            )
            .child(div().flex_1())
            .child(
                icon_button("qwen-web-background", "Run in background", "minus").on_click(
                    |_, window, _| {
                        // Same as dismissing the window: stay ordered in but
                        // invisible, so WebKit keeps running animation frames
                        // and Qwen keeps drawing its message list.
                        #[cfg(all(target_os = "macos", not(test)))]
                        crate::traffic_lights::conceal_host(window);
                        #[cfg(any(not(target_os = "macos"), test))]
                        window.minimize_window();
                    },
                ),
            )
            .child(
                icon_button("qwen-web-reload", "Reload Qwen Web", "refresh")
                    .when(self.active.is_some(), |d| d.opacity(0.35))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.active.is_none() {
                            this.page.read(cx).navigation("reload");
                        }
                    })),
            );
        let status = div()
            .id("qwen-web-status")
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
                    icon_button("qwen-web-stop", "Stop current Qwen Web response", "square")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_current("Qwen Web stopped", cx)
                        })),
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
