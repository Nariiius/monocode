//! Local document engine only. The app bridge is never installed in a browser
//! or in user-authored HTML; embedded HTML runs in an opaque sandboxed frame.
use gpui::{Context, EventEmitter, Window, prelude::*};
use std::sync::Arc;
#[cfg(target_os = "macos")]
use {
    objc2::{
        DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, rc::Retained,
        runtime::ProtocolObject,
    },
    objc2_app_kit::{NSView, NSWindowOrderingMode},
    objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString},
    objc2_web_kit::{
        WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKScriptMessage,
        WKScriptMessageHandler, WKUserContentController, WKWebView, WKWebViewConfiguration,
        WKWebsiteDataStore,
    },
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    std::{cell::RefCell, rc::Rc},
};

pub(crate) struct Message(pub serde_json::Value);
pub(crate) struct DocumentSurface {
    markup: Arc<str>,
    theme: Option<serde_json::Value>,
    #[cfg(target_os = "macos")]
    view: Rc<RefCell<Option<Hosted>>>,
}
impl EventEmitter<Message> for DocumentSurface {}
impl DocumentSurface {
    pub(crate) fn new(markup: String) -> Self {
        Self {
            markup: markup.into(),
            theme: None,
            #[cfg(target_os = "macos")]
            view: Rc::new(RefCell::new(None)),
        }
    }
    pub(crate) fn send(&self, value: &serde_json::Value) {
        #[cfg(target_os = "macos")]
        if let Some(view) = self.view.borrow().as_ref() {
            let source = format!("window.monocode?.receive({})", value);
            unsafe {
                view.web
                    .evaluateJavaScript_completionHandler(&NSString::from_str(&source), None);
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = value;
    }
    pub(crate) fn hide(&self) {
        #[cfg(target_os = "macos")]
        if let Some(view) = self.view.borrow().as_ref() {
            view.clip.setHidden(true);
        }
    }
    pub(crate) fn is_native_focused(&self, window: &Window) -> bool {
        #[cfg(target_os = "macos")]
        {
            let host = self.view.borrow();
            let Some(view) = host.as_ref() else {
                return false;
            };
            if view.clip.isHidden() {
                return false;
            }
            let Ok(handle) = HasWindowHandle::window_handle(window) else {
                return false;
            };
            let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
                return false;
            };
            let parent = unsafe { &*handle.ns_view.as_ptr().cast::<NSView>() };
            return parent
                .window()
                .and_then(|native_window| native_window.firstResponder())
                .and_then(|responder| {
                    responder
                        .downcast_ref::<NSView>()
                        .map(|v| v.isDescendantOf(&view.clip))
                })
                .unwrap_or(false);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = window;
            false
        }
    }
}
#[cfg(target_os = "macos")]
struct Bridge {
    entity: gpui::WeakEntity<DocumentSurface>,
    app: gpui::AsyncApp,
}
#[cfg(target_os = "macos")]
define_class!(
    #[unsafe(super(NSObject))]
    #[name = "MonocodeDocumentBridge"]
    #[thread_kind=MainThreadOnly]
    #[ivars=Bridge]
    struct Handler;
    unsafe impl NSObjectProtocol for Handler {}
    unsafe impl WKScriptMessageHandler for Handler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        unsafe fn message(&self, _: &WKUserContentController, message: &WKScriptMessage) {
            if !unsafe { message.frameInfo().isMainFrame() } {
                return;
            }
            let body = unsafe { message.body() };
            let Some(body) = body.downcast_ref::<NSString>() else {
                return;
            };
            let s = body.to_string();
            if s.len() > 4 * 1024 * 1024 {
                return;
            }
            if let Ok(value) = serde_json::from_str(&s) {
                let _ = self
                    .ivars()
                    .entity
                    .update(&mut self.ivars().app.clone(), |_, cx| {
                        cx.emit(Message(value))
                    });
            }
        }
    }
    unsafe impl WKNavigationDelegate for Handler {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        unsafe fn decide(
            &self,
            _: &WKWebView,
            action: &WKNavigationAction,
            reply: &block2::DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let url = unsafe { action.request().URL() }
                .and_then(|u| u.absoluteString())
                .map(|u| u.to_string());
            // Workers do not navigate frames. In particular, a blob document
            // must never replace the app-owned top frame while retaining its
            // privileged script-message controller.
            let allowed = url.is_none_or(|s| s == "about:blank" || s == "about:srcdoc");
            reply.call((if allowed {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            },));
        }
    }
);
#[cfg(target_os = "macos")]
define_class!(
    #[unsafe(super(NSView))]
    #[name="MonocodeDocumentClip"]
    #[thread_kind=MainThreadOnly]
    struct Clip;
    unsafe impl NSObjectProtocol for Clip {}
    impl Clip { #[unsafe(method(isFlipped))] fn flipped(&self)->bool {true} }
);
#[cfg(target_os = "macos")]
struct Hosted {
    clip: Retained<Clip>,
    web: Retained<WKWebView>,
    _handler: Retained<Handler>,
}
impl gpui::Render for DocumentSurface {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let color = |value: gpui::Hsla| {
            let value: gpui::Rgba = value.into();
            format!(
                "rgba({},{},{},{})",
                (value.r * 255.) as u8,
                (value.g * 255.) as u8,
                (value.b * 255.) as u8,
                value.a
            )
        };
        let theme = serde_json::json!({"type":"theme","scheme":if crate::theme::is_light(){"light"}else{"dark"},"colors":{"--ink":color(crate::theme::content(1.)),"--muted":color(crate::theme::content(0.5)),"--accent":color(crate::theme::accent_color()),"--hover":color(crate::theme::content(0.08)),"--stroke":color(crate::right_panel::stroke()),"--background":color(crate::theme::background_base())}});
        if self.theme.as_ref() != Some(&theme) {
            self.send(&theme);
            self.theme = Some(theme);
        }
        #[cfg(target_os = "macos")]
        {
            let view = self.view.clone();
            let html = self.markup.clone();
            let bridge = Bridge {
                entity: cx.entity().downgrade(),
                app: cx.to_async(),
            };
            gpui::canvas(
                |bounds, window, _| window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal),
                move |bounds, hitbox, window, _| {
                    if window.native_view_occluded(&hitbox) {
                        if let Some(view) = view.borrow().as_ref() {
                            view.clip.setHidden(true);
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
                    let mut host = view.borrow_mut();
                    if clipped.size.width <= gpui::px(0.) || clipped.size.height <= gpui::px(0.) {
                        if let Some(h) = host.as_ref() {
                            h.clip.setHidden(true);
                        }
                        return;
                    }
                    let x = f64::from(clipped.origin.x);
                    let y = f64::from(clipped.origin.y);
                    let w = f64::from(clipped.size.width);
                    let h = f64::from(clipped.size.height);
                    let y = if parent.isFlipped() {
                        y
                    } else {
                        parent.bounds().size.height - y - h
                    };
                    let rect = NSRect::new(NSPoint::new(x, y), NSSize::new(w, h));
                    let web_rect = NSRect::new(
                        NSPoint::new(
                            f64::from(bounds.left() - clipped.left()),
                            f64::from(bounds.top() - clipped.top()),
                        ),
                        NSSize::new(f64::from(bounds.size.width), f64::from(bounds.size.height)),
                    );
                    if host.is_none() {
                        let Some(mtm) = MainThreadMarker::new() else {
                            return;
                        };
                        unsafe {
                            let clip: Retained<Clip> =
                                msg_send![Clip::alloc(mtm),initWithFrame:rect];
                            clip.setWantsLayer(true);
                            clip.setClipsToBounds(true);
                            let config = WKWebViewConfiguration::new(mtm);
                            config
                                .preferences()
                                .setJavaScriptCanOpenWindowsAutomatically(false);
                            config.setWebsiteDataStore(
                                &WKWebsiteDataStore::nonPersistentDataStore(mtm),
                            );
                            let handler = Handler::alloc(mtm).set_ivars(Bridge {
                                entity: bridge.entity.clone(),
                                app: bridge.app.clone(),
                            });
                            let handler: Retained<Handler> = msg_send![super(handler), init];
                            config.userContentController().addScriptMessageHandler_name(
                                ProtocolObject::from_ref(&*handler),
                                &NSString::from_str("document"),
                            );
                            let web = WKWebView::initWithFrame_configuration(
                                WKWebView::alloc(mtm),
                                web_rect,
                                &config,
                            );
                            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*handler)));
                            web.loadHTMLString_baseURL(&NSString::from_str(&html), None);
                            clip.addSubview(&web);
                            *host = Some(Hosted {
                                clip,
                                web,
                                _handler: handler,
                            });
                        }
                    }
                    if let Some(view) = host.as_mut() {
                        parent.addSubview_positioned_relativeTo(
                            &view.clip,
                            NSWindowOrderingMode::Above,
                            None,
                        );
                        view.clip.setFrame(rect);
                        view.web.setFrame(web_rect);
                        unsafe {
                            view.web.setPageZoom(f64::from(zoom));
                        }
                        view.clip.setHidden(false);
                    }
                },
            )
            .size_full()
            .into_any_element()
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = cx;
            gpui::div().p_4().child("This document engine currently requires macOS. Source editing remains available.").into_any_element()
        }
    }
}
#[cfg(target_os = "macos")]
impl Drop for DocumentSurface {
    fn drop(&mut self) {
        if let Some(view) = self.view.borrow_mut().take() {
            unsafe {
                view.web
                    .configuration()
                    .userContentController()
                    .removeScriptMessageHandlerForName(&NSString::from_str("document"));
            }
            view.clip.removeFromSuperview();
        }
    }
}
