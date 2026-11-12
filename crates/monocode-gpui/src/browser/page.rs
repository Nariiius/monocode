//! Native WebKit host. Arbitrary sites have no message handler or app bridge.
#[cfg(not(target_os = "macos"))]
use crate::theme::*;
use gpui::{Context, EventEmitter, Window, prelude::*};
use monocode_core::browser::{Profile, Tab};
use serde_json::Value;
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use {
    objc2::{
        AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
        rc::Retained,
        runtime::{AnyObject, ProtocolObject},
    },
    objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSView, NSWindowOrderingMode,
    },
    objc2_foundation::{
        NSData, NSDictionary, NSError, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize,
        NSString, NSURL, NSURLRequest, NSURLResponse, NSUUID,
    },
    objc2_web_kit::*,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    std::{cell::RefCell, rc::Rc},
};

pub(crate) enum Event {
    Loaded {
        url: String,
        title: String,
    },
    Failed(String),
    Targets(Value),
    Popup(String),
    Picked(Value),
    Download {
        key: usize,
        path: PathBuf,
        state: String,
    },
}
pub(crate) struct Page {
    initial: Tab,
    profile: Profile,
    downloads: PathBuf,
    visible: bool,
    locked: bool,
    remote: Option<monocode_core::browser::remote::Remote>,
    remote_pending: std::cell::RefCell<Vec<RemoteReply>>,
    remote_image: Option<std::sync::Arc<gpui::Image>>,
    remote_size: [u32; 2],
    remote_bounds: std::rc::Rc<std::cell::Cell<gpui::Bounds<gpui::Pixels>>>,
    remote_task: Option<gpui::Task<()>>,
    callbacks: async_channel::Sender<Box<dyn FnOnce()>>,
    _callback_task: gpui::Task<()>,
    #[cfg(target_os = "macos")]
    pub(super) host: Rc<RefCell<Option<Hosted>>>,
}
fn queue_callback(
    callbacks: &async_channel::Sender<Box<dyn FnOnce()>>,
    callback: impl FnOnce() + 'static,
) {
    let _ = callbacks.try_send(Box::new(callback));
}
impl EventEmitter<Event> for Page {}
type RemoteReply = (
    async_channel::Receiver<Result<Value, String>>,
    Box<dyn FnOnce(Result<Value, String>)>,
);
impl Page {
    pub(super) fn remote(
        endpoint: &str,
        directory: PathBuf,
        cx: &mut Context<Self>,
    ) -> Result<Self, String> {
        let remote =
            monocode_core::browser::remote::Remote::connect(endpoint, include_str!("page.js"))?;
        let frames = remote.frames.clone();
        let mut page = Self::new(Tab::default(), Profile::default(), directory, cx);
        page.remote = Some(remote);
        page.remote_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                if this
                    .update(cx, |this, cx| {
                        while let Ok(frame) = frames.try_recv() {
                            match frame {
                                Ok(v) => {
                                    if let Some(frame) = v["frame"].as_str() {
                                        use base64::Engine;
                                        if let Ok(bytes) =
                                            base64::engine::general_purpose::STANDARD.decode(frame)
                                        {
                                            if let Some((w, h)) = image::ImageReader::new(
                                                std::io::Cursor::new(&bytes),
                                            )
                                            .with_guessed_format()
                                            .ok()
                                            .and_then(|r| r.into_dimensions().ok())
                                            {
                                                if w==0||h==0||u64::from(w)*u64::from(h)>16_000_000 {cx.emit(Event::Failed("Remote frame exceeds the 16 megapixel display limit".into()));continue;}
                                                this.remote_size = [w, h];
                                            }else{continue;
                                            }
                                            let image=std::sync::Arc::new(gpui::Image::from_bytes(
                                                    gpui::ImageFormat::Jpeg,
                                                    bytes,
                                                ));
                                            if let Some(old)=this.remote_image.replace(image.clone()) && old.id()!=image.id(){gpui::ImageSource::Image(old).evict(cx);}
                                        }
                                        let status = &v["status"];
                                        if let Some(url) = status["url"].as_str()
                                            && this.initial.url != url
                                        {
                                            this.initial.url = url.into();
                                            cx.emit(Event::Loaded {
                                                url: url.into(),
                                                title: status["title"]
                                                    .as_str()
                                                    .unwrap_or_default()
                                                    .into(),
                                            });
                                        }
                                        if status["chromeTargets"].is_array() {
                                            cx.emit(Event::Targets(status.clone()));
                                        }
                                        if status["pick"].is_object() {
                                            cx.emit(Event::Picked(status["pick"].clone()));
                                        }
                                    }
                                }
                                Err(e) => cx.emit(Event::Failed(e)),
                            }
                        }
                        let pending = this.remote_pending.take();
                        let mut waiting = Vec::new();
                        for (rx, reply) in pending {
                            match rx.try_recv() {
                                Ok(result) => this.defer(move || reply(result)),
                                Err(async_channel::TryRecvError::Empty) => {
                                    waiting.push((rx, reply))
                                }
                                Err(_) => this.defer(move || {
                                    reply(Err("Remote browser operation cancelled".into()))
                                }),
                            }
                        }
                        this.remote_pending.borrow_mut().extend(waiting);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
        Ok(page)
    }
    fn defer(&self, callback: impl FnOnce() + 'static) {
        queue_callback(&self.callbacks, callback);
    }
    pub(super) fn stop_remote(&self) {
        if let Some(remote) = &self.remote {
            remote.stop();
        }
    }
    pub(crate) fn new(
        tab: Tab,
        profile: Profile,
        downloads: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let (callbacks, rx) = async_channel::unbounded::<Box<dyn FnOnce()>>();
        cx.on_release(|this, cx| {
            if let Some(image) = this.remote_image.take() {
                gpui::ImageSource::Image(image).evict(cx);
            }
        })
        .detach();
        let callback_task = cx.spawn(async move |_, _| {
            while let Ok(callback) = rx.recv().await {
                callback();
            }
        });
        Self {
            callbacks,
            _callback_task: callback_task,
            initial: tab,
            profile,
            downloads,
            visible: true,
            locked: false,
            remote: None,
            remote_pending: Default::default(),
            remote_image: None,
            remote_size: [1280, 800],
            remote_bounds: Default::default(),
            remote_task: None,
            #[cfg(target_os = "macos")]
            host: Rc::new(RefCell::new(None)),
        }
    }
    pub(crate) fn visible(&mut self, visible: bool) {
        self.visible = visible;
        #[cfg(target_os = "macos")]
        if !visible && let Some(host) = self.host.borrow().as_ref() {
            host.clip.setHidden(true);
        }
    }
    pub(crate) fn lock(&mut self, locked: bool) {
        self.locked = locked;
        #[cfg(target_os = "macos")]
        if let Some(h) = self.host.borrow().as_ref() {
            h.clip.ivars().set(!locked);
            if locked
                && let Some(window) = h.web.window()
                && let Some(responder) = window.firstResponder()
                && let Some(view) = responder.downcast_ref::<NSView>()
                && view.isDescendantOf(&h.web)
                && let Some(parent) = (unsafe { h.clip.superview() })
            {
                window.makeFirstResponder(Some(&parent));
            }
        }
    }
    pub(crate) fn navigate(&mut self, url: &str) -> Result<(), String> {
        self.initial.url = url.into();
        if let Some(remote) = &self.remote {
            let _ = remote.execute(serde_json::json!({"action":"navigate","url":url}));
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        if let Some(host) = self.host.borrow().as_ref() {
            load(&host.web, url)?;
        }
        Ok(())
    }
    pub(crate) fn navigation(&self, action: &str) {
        if let Some(remote) = &self.remote {
            let _ = remote.execute(serde_json::json!({"action":action}));
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(h) = self.host.borrow().as_ref() {
            unsafe {
                match action {
                    "back" => {
                        h.web.goBack();
                    }
                    "forward" => {
                        h.web.goForward();
                    }
                    "hard-reload" => {
                        h.web.reloadFromOrigin();
                    }
                    "stop" => h.web.stopLoading(),
                    _ => {
                        h.web.reload();
                    }
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = action;
    }
    pub(super) fn eval(&self, input: Value, reply: impl FnOnce(Result<Value, String>) + 'static) {
        if let Some(remote) = &self.remote {
            self.remote_pending
                .borrow_mut()
                .push((remote.execute(input), Box::new(reply)));
            return;
        }
        #[cfg(target_os = "macos")]
        {
            let Some(host) = self.host.borrow().as_ref().map(|h| h.web.clone()) else {
                self.defer(move || reply(Err("The browser page is still opening".into())));
                return;
            };
            let source = format!(
                "JSON.stringify((()=>{{try{{return {{result:window.__monocodeBrowser?.run({input})}}}}catch(e){{return {{error:String(e.message||e)}}}}}})())"
            );
            evaluate(&host, &source, reply);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = input;
            self.defer(move || reply(Err("The embedded browser currently requires macOS".into())));
        }
    }
    #[cfg(all(feature = "ui-audit", target_os = "macos"))]
    pub(crate) fn audit_claude_script(
        &self,
        script: &str,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        let Some(web) = self.host.borrow().as_ref().map(|h| h.web.clone()) else {
            self.defer(move || reply(Err("Claude page is not mounted".into())));
            return;
        };
        let source = format!(
            "JSON.stringify((()=>{{try{{if(location.origin!=='https://claude.ai')throw Error('Claude origin required');return {{result:(()=>{{{script}}})()}}}}catch(e){{return {{error:String(e)}}}}}})())"
        );
        evaluate(&web, &source, reply);
    }
    #[cfg(all(feature = "ui-audit", target_os = "macos"))]
    pub(crate) fn audit_qwen_script(
        &self,
        script: &str,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        let Some(web) = self.host.borrow().as_ref().map(|h| h.web.clone()) else {
            self.defer(move || reply(Err("Qwen page is not mounted".into())));
            return;
        };
        let source = format!(
            "JSON.stringify((()=>{{try{{if(location.origin!=='https://chat.qwen.ai')throw Error('Qwen origin required');return {{result:(()=>{{{script}}})()}}}}catch(e){{return {{error:String(e)}}}}}})())"
        );
        evaluate(&web, &source, reply);
    }
    pub(crate) fn qwen(
        &self,
        action: &str,
        input: &Value,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        #[cfg(target_os = "macos")]
        {
            let Some(host) = self.host.borrow().as_ref().map(|h| h.web.clone()) else {
                self.defer(move || reply(Err("The browser page is still opening".into())));
                return;
            };
            // Qwen renders its user text on animation frames. Its background
            // account host must continue page layout for DOM ownership checks.
            unsafe {
                host.configuration()
                    .preferences()
                    .setInactiveSchedulingPolicy(objc2_web_kit::WKInactiveSchedulingPolicy::None);
            }
            let source = monocode_core::provider::qwen_web::source(action, input);
            #[cfg(feature = "ui-audit")]
            let source = std::env::var_os("MONOCODE_QWEN_AUDIT_DIR")
                .and_then(|r| std::fs::read_to_string(std::path::PathBuf::from(r).join("adapter.js")).ok())
                .map(|script| {
                    let action = serde_json::to_string(action).unwrap();
                    format!("JSON.stringify((()=>{{try{{const run={script};return {{result:run({action},{input})}}}}catch(e){{return {{error:String(e)}}}}}})())")
                }).unwrap_or(source);

            let callbacks = self.callbacks.clone();
            evaluate(&host, &source, move |result| {
                queue_callback(&callbacks, move || reply(result))
            });
        }
        #[cfg(not(target_os = "macos"))]
        self.defer(move || reply(Err("Qwen Web currently requires macOS".into())));
    }
    /// Fixed, origin-checked Claude web adapter. This exposes no arbitrary
    /// script transport and never supplies a native bridge to website code.
    pub(crate) fn claude(
        &self,
        action: &str,
        input: &Value,
        reply: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        #[cfg(target_os = "macos")]
        {
            let Some(host) = self.host.borrow().as_ref().map(|h| h.web.clone()) else {
                self.defer(move || reply(Err("The browser page is still opening".into())));
                return;
            };
            let source = if let Some(action) = action.strip_prefix("usage-") {
                monocode_core::provider::claude_web_usage::source(action, input)
            } else {
                monocode_core::provider::claude_web::source(action, input)
            };
            #[cfg(feature = "ui-audit")]
            let source = if !action.starts_with("usage-") {
                std::env::var_os("MONOCODE_CLAUDE_AUDIT_DIR").and_then(|r| std::fs::read_to_string(std::path::PathBuf::from(r).join("adapter.js")).ok()).map(|script| {
                    let action=serde_json::to_string(action).unwrap();
                    format!("JSON.stringify((()=>{{try{{const run={script};return {{result:run({action},{input})}}}}catch(e){{return {{error:String(e)}}}}}})())")
                }).unwrap_or(source)
            } else {
                source
            };
            #[cfg(feature = "ui-audit")]
            let reply = {
                let action = action.to_owned();
                let input = input.clone();
                move |result: Result<Value, String>| {
                    if let Some(root) = std::env::var_os("MONOCODE_CLAUDE_AUDIT_DIR") {
                        use std::io::Write;
                        let path = std::path::PathBuf::from(root).join("frames.jsonl");
                        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 32 * 1024 * 1024) {
                            let _ = std::fs::rename(&path, path.with_extension("previous.jsonl"));
                        }
                        if let Ok(mut file) = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(path)
                        {
                            let _ = writeln!(
                                file,
                                "{}",
                                serde_json::json!({"at":monocode_core::usage::now_ms(),"action":action,"input":input,"result":result})
                            );
                        }
                    }
                    reply(result);
                }
            };
            // WebKit can complete while GPUI is inside a native event/update.
            // Never re-enter App's RefCell from that callback; deliver it on
            // the existing foreground callback queue after the lease ends.
            let callbacks = self.callbacks.clone();
            evaluate(&host, &source, move |result| {
                queue_callback(&callbacks, move || reply(result));
            });
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (action, input);
            self.defer(move || reply(Err("Claude Web currently requires macOS".into())));
        }
    }
    pub(super) fn capture(
        &self,
        path: PathBuf,
        pdf: bool,
        reply: impl FnOnce(Result<PathBuf, String>) + 'static,
    ) {
        self.capture_impl(path, pdf, None, reply);
    }
    pub(super) fn capture_element(
        &self,
        path: PathBuf,
        capture: &Value,
        reply: impl FnOnce(Result<PathBuf, String>) + 'static,
    ) {
        match monocode_core::browser::capture_region(capture) {
            Ok(region) => self.capture_impl(path, false, Some(region), reply),
            Err(error) => self.defer(move || reply(Err(error))),
        }
    }
    fn capture_impl(
        &self,
        path: PathBuf,
        pdf: bool,
        region: Option<monocode_core::browser::CaptureRegion>,
        reply: impl FnOnce(Result<PathBuf, String>) + 'static,
    ) {
        if let Some(remote) = &self.remote {
            let mut input = serde_json::json!({"action":if pdf{"pdf"}else{"screenshot"}});
            if let Some(region) = region {
                let [x, y, width, height] = region.rect;
                input["clip"] = serde_json::json!({"x":x+region.scroll[0],"y":y+region.scroll[1],"width":width,"height":height,"scale":1});
            }
            let rx = remote.execute(input);
            self.remote_pending.borrow_mut().push((
                rx,
                Box::new(move |r| {
                    use base64::Engine;
                    reply(r.and_then(|v| {
                        let bytes = base64::engine::general_purpose::STANDARD
                            .decode(
                                v["data"]
                                    .as_str()
                                    .ok_or("Remote capture returned no data")?,
                            )
                            .map_err(|e| e.to_string())?;
                        write_capture(&path, &bytes)
                    }));
                }),
            ));
            return;
        }
        #[cfg(target_os = "macos")]
        {
            let Some(web) = self.host.borrow().as_ref().map(|h| h.web.clone()) else {
                self.defer(move || reply(Err("The browser page is still opening".into())));
                return;
            };
            let reply = RefCell::new(Some(reply));
            if pdf {
                let cb = block2::RcBlock::new(move |data: *mut NSData, error: *mut NSError| {
                    let r = if !error.is_null() {
                        Err(unsafe { &*error }.localizedDescription().to_string())
                    } else if data.is_null() {
                        Err("WebKit did not return PDF bytes".into())
                    } else {
                        write_capture(&path, &unsafe { &*data }.to_vec())
                    };
                    if let Some(reply) = reply.borrow_mut().take() {
                        reply(r);
                    }
                });
                unsafe {
                    web.createPDFWithConfiguration_completionHandler(None, &cb);
                }
            } else {
                let cb = block2::RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
                    let r = (|| {
                        if !error.is_null() {
                            return Err(unsafe { &*error }.localizedDescription().to_string());
                        }
                        if image.is_null() {
                            return Err("WebKit did not return an image".into());
                        }
                        let data = unsafe { &*image }
                            .TIFFRepresentation()
                            .ok_or("No image data")?;
                        let bitmap = NSBitmapImageRep::imageRepWithData(&data)
                            .ok_or("Could not encode screenshot")?;
                        let properties = NSDictionary::new();
                        let png = unsafe {
                            bitmap.representationUsingType_properties(
                                NSBitmapImageFileType::PNG,
                                &properties,
                            )
                        }
                        .ok_or("Could not encode screenshot")?;
                        write_capture(&path, &png.to_vec())
                    })();
                    if let Some(reply) = reply.borrow_mut().take() {
                        reply(r);
                    }
                });
                unsafe {
                    let config = region.map(|region| {
                        let config = WKSnapshotConfiguration::new(
                            MainThreadMarker::new()
                                .expect("WebKit capture runs on the main thread"),
                        );
                        let factor = web.bounds().size.width / region.viewport[0];
                        let [x, y, w, h] = region.rect;
                        config.setRect(NSRect::new(
                            NSPoint::new(x * factor, y * factor),
                            NSSize::new(w * factor, h * factor),
                        ));
                        config
                    });
                    web.takeSnapshotWithConfiguration_completionHandler(config.as_deref(), &cb);
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (path, pdf);
            self.defer(move || reply(Err("Capture requires macOS WebKit".into())));
        }
    }
    pub(crate) fn cancel_download(&self, key: usize) {
        #[cfg(target_os = "macos")]
        if let Some(h) = self.host.borrow().as_ref()
            && let Some(d) = h.handler.ivars().downloads.borrow().get(&key)
        {
            unsafe {
                d.cancel(None);
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = key;
    }
    pub(super) fn set_user_agent(&mut self, agent: String) {
        self.profile.user_agent = agent.clone();
        #[cfg(target_os = "macos")]
        if let Some(h) = self.host.borrow().as_ref() {
            let agent = NSString::from_str(&agent);
            unsafe {
                h.web
                    .setCustomUserAgent(if agent.is_empty() { None } else { Some(&agent) });
            }
        }
    }
    pub(super) fn cookie_import(
        &self,
        cookies: Vec<super::cookies::Cookie>,
        clear_google: bool,
        reply: impl FnOnce(Result<usize, String>) + 'static,
    ) {
        #[cfg(target_os = "macos")]
        if let Some(h) = self.host.borrow().as_ref() {
            super::cookies::apply(&h.web, cookies, clear_google, reply);
            return;
        }
        let _ = (cookies, clear_google);
        self.defer(move || reply(Err("Browser page is not ready".into())));
    }
}
#[cfg(target_os = "macos")]
fn write_capture(path: &std::path::Path, bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    if bytes.len() > 32 * 1024 * 1024 {
        return Err("Capture exceeds 32 MB".into());
    }
    let parent = path.parent().ok_or("Capture folder unavailable")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    Ok(path.into())
}
#[cfg(target_os = "macos")]
fn load(web: &WKWebView, url: &str) -> Result<(), String> {
    let url = NSURL::URLWithString(&NSString::from_str(url)).ok_or("Invalid address")?;
    let request = NSURLRequest::requestWithURL(&url);
    unsafe {
        web.loadRequest(&request);
    }
    Ok(())
}
#[cfg(target_os = "macos")]
fn evaluate(web: &WKWebView, source: &str, reply: impl FnOnce(Result<Value, String>) + 'static) {
    let reply = RefCell::new(Some(reply));
    let block = block2::RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
        let result = (|| {
            if !error.is_null() {
                return Err(unsafe { &*error }.localizedDescription().to_string());
            }
            if value.is_null() {
                return Ok(Value::Null);
            }
            let object = unsafe { &*value };
            let string = object
                .downcast_ref::<NSString>()
                .ok_or("Browser script returned a non-text result")?;
            let string = string.to_string();
            if string.len() > 4 * 1024 * 1024 {
                return Err("Browser result exceeds 4 MB".into());
            }
            let result: Value = serde_json::from_str(&string).map_err(|e| e.to_string())?;
            if let Some(e) = result["error"].as_str() {
                return Err(e.into());
            }
            Ok(result["result"].clone())
        })();
        if let Some(reply) = reply.borrow_mut().take() {
            reply(result);
        }
    });
    unsafe {
        web.evaluateJavaScript_completionHandler(&NSString::from_str(source), Some(&block));
    }
}
#[cfg(target_os = "macos")]
struct DelegateState {
    entity: gpui::WeakEntity<Page>,
    app: gpui::AsyncApp,
    folder: PathBuf,
    downloads: RefCell<std::collections::HashMap<usize, Retained<WKDownload>>>,
}
#[cfg(target_os = "macos")]
impl DelegateState {
    fn emit(&self, event: Event) {
        let _ = self
            .entity
            .update(&mut self.app.clone(), |_, cx| cx.emit(event));
    }
}
#[cfg(target_os = "macos")]
define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MonocodeBrowserDelegate"]
    #[thread_kind=MainThreadOnly]
    #[ivars=DelegateState]
    struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        unsafe fn navigation(
            &self,
            _: &WKWebView,
            action: &WKNavigationAction,
            reply: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let url = unsafe { action.request().URL() }
                .and_then(|u| u.absoluteString())
                .map(|s| s.to_string())
                .unwrap_or_default();
            let allowed = url.starts_with("https://")
                || url.starts_with("http://")
                || url == "about:blank"
                || url.starts_with("blob:");
            if unsafe { action.targetFrame() }.is_none() && allowed {
                self.ivars().emit(Event::Popup(url));
                reply.call((WKNavigationActionPolicy::Cancel,));
                return;
            }
            let policy = if !allowed {
                WKNavigationActionPolicy::Cancel
            } else if unsafe { action.shouldPerformDownload() } {
                WKNavigationActionPolicy::Download
            } else {
                WKNavigationActionPolicy::Allow
            };
            reply.call((policy,));
        }
        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        unsafe fn response(
            &self,
            _: &WKWebView,
            response: &WKNavigationResponse,
            reply: &block2::DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            reply.call((if unsafe { response.canShowMIMEType() } {
                WKNavigationResponsePolicy::Allow
            } else {
                WKNavigationResponsePolicy::Download
            },));
        }
        #[unsafe(method(webView:didFinishNavigation:))]
        unsafe fn finish(&self, web: &WKWebView, _: Option<&WKNavigation>) {
            let url = unsafe { web.URL() }
                .and_then(|u| u.absoluteString())
                .map(|u| u.to_string())
                .unwrap_or_default();
            let title = unsafe { web.title() }
                .map(|s| s.to_string())
                .unwrap_or_else(|| url.clone());
            self.ivars().emit(Event::Loaded { url, title });
        }
        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        unsafe fn failed(&self, _: &WKWebView, _: Option<&WKNavigation>, error: &NSError) {
            self.ivars()
                .emit(Event::Failed(error.localizedDescription().to_string()));
        }
        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        unsafe fn action_download(
            &self,
            _: &WKWebView,
            _: &WKNavigationAction,
            download: &WKDownload,
        ) {
            unsafe {
                download.setDelegate(Some(ProtocolObject::from_ref(self)));
            }
            self.ivars()
                .downloads
                .borrow_mut()
                .insert(download as *const _ as usize, download.retain());
        }
        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        unsafe fn response_download(
            &self,
            _: &WKWebView,
            _: &WKNavigationResponse,
            download: &WKDownload,
        ) {
            unsafe {
                download.setDelegate(Some(ProtocolObject::from_ref(self)));
            }
            self.ivars()
                .downloads
                .borrow_mut()
                .insert(download as *const _ as usize, download.retain());
        }
    }
    unsafe impl WKDownloadDelegate for Delegate {
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        unsafe fn destination(
            &self,
            download: &WKDownload,
            _: &NSURLResponse,
            name: &NSString,
            reply: &block2::DynBlock<dyn Fn(*mut NSURL)>,
        ) {
            let name = name.to_string();
            let name = std::path::Path::new(&name)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("download");
            let path = self
                .ivars()
                .folder
                .join(format!("{}-{name}", monocode_core::mono::new_id()));
            if std::fs::create_dir_all(&self.ivars().folder).is_err() {
                reply.call((std::ptr::null_mut(),));
                return;
            }
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            self.ivars().emit(Event::Download {
                key: download as *const _ as usize,
                path,
                state: "Downloading".into(),
            });
            reply.call((Retained::as_ptr(&url).cast_mut(),));
        }
        #[unsafe(method(downloadDidFinish:))]
        unsafe fn done(&self, download: &WKDownload) {
            self.ivars()
                .downloads
                .borrow_mut()
                .remove(&(download as *const _ as usize));
            self.ivars().emit(Event::Download {
                key: download as *const _ as usize,
                path: PathBuf::new(),
                state: "Complete".into(),
            });
        }
        #[unsafe(method(download:didFailWithError:resumeData:))]
        unsafe fn download_failed(
            &self,
            download: &WKDownload,
            error: &NSError,
            _: Option<&NSData>,
        ) {
            self.ivars()
                .downloads
                .borrow_mut()
                .remove(&(download as *const _ as usize));
            self.ivars().emit(Event::Download {
                key: download as *const _ as usize,
                path: PathBuf::new(),
                state: error.localizedDescription().to_string(),
            });
        }
    }
);
#[cfg(target_os = "macos")]
define_class!(#[unsafe(super(NSView))]#[name="MonocodeBrowserClip"]#[thread_kind=MainThreadOnly]#[ivars=std::cell::Cell<bool>]struct Clip;unsafe impl NSObjectProtocol for Clip{}impl Clip{#[unsafe(method(isFlipped))]fn flipped(&self)->bool{true}#[unsafe(method_id(hitTest:))]fn hit_test(&self,point:NSPoint)->Option<Retained<NSView>>{if self.ivars().get(){unsafe{msg_send![super(self),hitTest:point]}}else{None}}});
#[cfg(target_os = "macos")]
pub(super) struct Hosted {
    clip: Retained<Clip>,
    web: Retained<WKWebView>,
    handler: Retained<Delegate>,
}
impl gpui::Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.remote.is_some() {
            return self.remote_view(cx);
        }
        #[cfg(target_os = "macos")]
        {
            let host = self.host.clone();
            let initial = self.initial.clone();
            let profile = self.profile.clone();
            let visible = self.visible;
            let locked = self.locked;
            let app = cx.to_async();
            let entity = cx.entity().downgrade();
            let folder = self.downloads.clone();
            gpui::canvas(
                |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
                move |bounds, hitbox, window, _| {
                    if !visible || window.native_view_occluded(&hitbox) {
                        if let Some(h) = host.borrow().as_ref() {
                            h.clip.setHidden(true);
                        }
                        return;
                    }
                    let Ok(handle) = window.window_handle() else {
                        return;
                    };
                    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
                        return;
                    };
                    let parent = unsafe { &*handle.ns_view.as_ptr().cast::<NSView>() };
                    let zoom = window.content_zoom();
                    let clipped = bounds
                        .intersect(&window.content_mask().bounds)
                        .map(|v| v * zoom);
                    let bounds = bounds.map(|v| v * zoom);
                    if clipped.size.width <= gpui::px(0.) || clipped.size.height <= gpui::px(0.) {
                        if let Some(h) = host.borrow().as_ref() {
                            h.clip.setHidden(true);
                        }
                        return;
                    }
                    let y = f64::from(clipped.origin.y);
                    let h = f64::from(clipped.size.height);
                    let y = if parent.isFlipped() {
                        y
                    } else {
                        parent.bounds().size.height - y - h
                    };
                    let rect = NSRect::new(
                        NSPoint::new(f64::from(clipped.origin.x), y),
                        NSSize::new(f64::from(clipped.size.width), h),
                    );
                    let frame = NSRect::new(
                        NSPoint::new(
                            f64::from(bounds.left() - clipped.left()),
                            f64::from(bounds.top() - clipped.top()),
                        ),
                        NSSize::new(f64::from(bounds.size.width), f64::from(bounds.size.height)),
                    );
                    let mut hosted = host.borrow_mut();
                    if hosted.is_none() {
                        let Some(mtm) = MainThreadMarker::new() else {
                            return;
                        };
                        unsafe {
                            let clip = Clip::alloc(mtm).set_ivars(std::cell::Cell::new(!locked));
                            let clip: Retained<Clip> = msg_send![super(clip),initWithFrame:rect];
                            clip.setWantsLayer(true);
                            clip.setClipsToBounds(true);
                            let config = WKWebViewConfiguration::new(mtm);
                            let identity =
                                monocode_core::browser::store_identity(&folder, &profile.id);
                            let uuid = NSUUID::initWithUUIDString(
                                NSUUID::alloc(),
                                &NSString::from_str(&identity),
                            );
                            if let Some(uuid) = uuid {
                                config.setWebsiteDataStore(
                                    &WKWebsiteDataStore::dataStoreForIdentifier(&uuid, mtm),
                                );
                            } else {
                                config.setWebsiteDataStore(
                                    &WKWebsiteDataStore::nonPersistentDataStore(mtm),
                                );
                            }
                            let script =
                                WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                                    WKUserScript::alloc(mtm),
                                    &NSString::from_str(include_str!("page.js")),
                                    WKUserScriptInjectionTime::AtDocumentStart,
                                    true,
                                );
                            config.userContentController().addUserScript(&script);
                            for extension in &profile.extensions {
                                for source in monocode_core::browser::extension_sources(extension) {
                                    let script =
                                        WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                                            WKUserScript::alloc(mtm),
                                            &NSString::from_str(&source),
                                            WKUserScriptInjectionTime::AtDocumentEnd,
                                            true,
                                        );
                                    config.userContentController().addUserScript(&script);
                                }
                            }
                            let web = WKWebView::initWithFrame_configuration(
                                WKWebView::alloc(mtm),
                                frame,
                                &config,
                            );
                            web.setInspectable(true);
                            if !profile.user_agent.is_empty() {
                                web.setCustomUserAgent(Some(&NSString::from_str(
                                    &profile.user_agent,
                                )));
                            }
                            let handler = Delegate::alloc(mtm).set_ivars(DelegateState {
                                entity: entity.clone(),
                                app: app.clone(),
                                folder: folder.clone(),
                                downloads: RefCell::default(),
                            });
                            let handler: Retained<Delegate> = msg_send![super(handler), init];
                            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*handler)));
                            let _ = load(&web, &initial.url);
                            clip.addSubview(&web);
                            *hosted = Some(Hosted { clip, web, handler });
                        }
                    }
                    if let Some(h) = hosted.as_mut() {
                        parent.addSubview_positioned_relativeTo(
                            &h.clip,
                            NSWindowOrderingMode::Above,
                            None,
                        );
                        h.clip.setFrame(rect);
                        h.web.setFrame(frame);
                        unsafe {
                            h.web.setPageZoom(f64::from(zoom));
                        }
                        h.clip.setHidden(false);
                    }
                },
            )
            .size_full()
            .into_any_element()
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
            gpui::div()
                .p_4()
                .text_color(content(0.5))
                .child("Embedded browsing currently requires macOS WebKit.")
                .into_any_element()
        }
    }
}
impl Page {
    fn remote_view(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let bounds = self.remote_bounds.clone();
        let size = self.remote_size;
        gpui::div().id("remote-browser-frame").size_full().relative().overflow_hidden().when_some(self.remote_image.clone(),|d,image|d.child(gpui::img(image).size_full().object_fit(gpui::ObjectFit::Contain)))
        .child(gpui::canvas(|_,_,_|{},move|b,_,_,_|bounds.set(b)).absolute().size_full())
        .on_mouse_down(gpui::MouseButton::Left,cx.listener(move|this,event:&gpui::MouseDownEvent,_,_|{if this.locked{return;}let b=this.remote_bounds.get();let scale=(b.size.width.as_f32()/size[0] as f32).min(b.size.height.as_f32()/size[1] as f32);if scale<=0.{return;}let left=b.left().as_f32()+(b.size.width.as_f32()-size[0] as f32*scale)/2.;let top=b.top().as_f32()+(b.size.height.as_f32()-size[1] as f32*scale)/2.;let x=(event.position.x.as_f32()-left)/scale;let y=(event.position.y.as_f32()-top)/scale;if x>=0.&&y>=0.&&x<size[0]as f32&&y<size[1]as f32{this.eval(serde_json::json!({"action":"pointer","x":x,"y":y}),|_|{});}}))
        .on_scroll_wheel(cx.listener(|this,event:&gpui::ScrollWheelEvent,_,_|{if this.locked{return;}let delta=event.delta.pixel_delta(gpui::px(16.));this.eval(serde_json::json!({"action":"scroll","x":-delta.x.as_f32(),"y":-delta.y.as_f32()}),|_|{});})).into_any_element()
    }
}
#[cfg(target_os = "macos")]
impl Drop for Page {
    fn drop(&mut self) {
        if let Some(h) = self.host.borrow_mut().take() {
            unsafe {
                h.web.stopLoading();
                for download in h.handler.ivars().downloads.borrow().values() {
                    download.cancel(None);
                }
            }
            h.clip.removeFromSuperview();
        }
    }
}

#[cfg(test)]
mod callback_tests {
    use super::queue_callback;
    use std::{cell::RefCell, rc::Rc};
    #[test]
    fn native_completion_waits_until_the_callers_ui_borrow_is_released() {
        let (sender, receiver) = async_channel::unbounded();
        let state = Rc::new(RefCell::new(0));
        let held = state.borrow_mut();
        let target = state.clone();
        queue_callback(&sender, move || *target.borrow_mut() += 1);
        assert_eq!(*held, 0);
        drop(held);
        receiver.try_recv().unwrap()();
        assert_eq!(*state.borrow(), 1);
        assert!(receiver.try_recv().is_err());
    }
}
