use super::{Forwarding, Shell};
use gpui::{AppContext, AsyncApp, WeakEntity, Window, px};
use objc2::{MainThreadMarker, msg_send, rc::Retained, runtime::AnyObject};
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSResponder, NSView};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    ptr::{self, NonNull},
    rc::Rc,
};

/// A window-local monitor reaches GPUI even when WKWebView or AVPlayerView is
/// AppKit's first responder. GPUI still translates the original NSEvent, so
/// keyboard layouts and configured shortcuts use its normal matching rules.
pub(super) struct NativeKeys {
    monitor: Retained<AnyObject>,
}
impl NativeKeys {
    pub(super) fn new(
        window: &Window,
        forwarding: Rc<Forwarding>,
        owner: WeakEntity<Shell>,
        app: AsyncApp,
    ) -> Option<Self> {
        let main = MainThreadMarker::new()?;
        let window_handle = window.window_handle();
        let handle = HasWindowHandle::window_handle(window).ok()?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return None;
        };
        let view = unsafe { Retained::retain(handle.ns_view.as_ptr().cast::<NSView>()) }?;
        let native_window = view.window()?;
        let block = block2::RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            let original = event.as_ptr();
            let event = unsafe { event.as_ref() };
            if !event
                .window(main)
                .is_some_and(|w| ptr::eq(&*w, &*native_window))
            {
                return original;
            }
            if event.r#type() == NSEventType::LeftMouseDown {
                let loc = event.locationInWindow();
                let super_pt = unsafe { view.superview() }
                    .map_or(loc, |s| s.convertPoint_fromView(loc, None));
                let hit_native = view.hitTest(super_pt).is_some_and(|hit| {
                    !ptr::eq(
                        (&*hit as *const NSView).cast::<()>(),
                        (&*view as *const NSView).cast::<()>(),
                    )
                });
                if hit_native {
                    let pt = view.convertPoint_fromView(loc, None);
                    let y = if view.isFlipped() {
                        pt.y as f32
                    } else {
                        (view.bounds().size.height - loc.y) as f32
                    };
                    let position = gpui::point(px(pt.x as f32), px(y));
                    let mut cx = app.clone();
                    let owner = owner.clone();
                    let _ = cx.update_window(window_handle, |_, window, cx| {
                        let _ = owner.update(cx, |this, cx| {
                            this.focus_native_click(position, window, cx);
                        });
                    });
                }
                return original;
            }
            if forwarding.native.get() {
                return original;
            }
            let in_chord = forwarding
                .chord_deadline
                .get()
                .is_some_and(|until| std::time::Instant::now() < until);
            if !in_chord
                && !event.modifierFlags().intersects(
                    NSEventModifierFlags::Command
                        | NSEventModifierFlags::Control
                        | NSEventModifierFlags::Option
                        | NSEventModifierFlags::Function,
                )
            {
                return original;
            }
            let responder = native_window.firstResponder();
            if responder.as_ref().is_none_or(|r| {
                ptr::eq(
                    (&**r as *const NSResponder).cast::<()>(),
                    (&*view as *const NSView).cast::<()>(),
                )
            }) {
                return original;
            }
            forwarding.handled.set(false);
            forwarding.native.set(true);
            // Keep the native first responder: forwarding does not select or
            // blur the HTML form, text selection, or video controls.
            let _: bool = unsafe { msg_send![&view, performKeyEquivalent: event] };
            forwarding.native.set(false);
            if forwarding.handled.get() {
                ptr::null_mut()
            } else {
                original
            }
        });
        let monitor = unsafe {
            NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                NSEventMask::KeyDown | NSEventMask::LeftMouseDown,
                &block,
            )
        }?;
        Some(Self { monitor })
    }
}
impl Drop for NativeKeys {
    fn drop(&mut self) {
        unsafe { NSEvent::removeMonitor(&self.monitor) };
    }
}
