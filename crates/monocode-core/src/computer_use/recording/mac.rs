//! A passive per-process tap, never a global keyboard logger. All native
//! resources and callback data remain on the hook thread until invalidation.
use super::*;
use std::{ffi::c_void, ptr};
type Ref = *const c_void;
#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    fn CGEventTapCreateForPid(
        pid: i32,
        place: u32,
        options: u32,
        mask: u64,
        callback: unsafe extern "C" fn(Ref, u32, Ref, *mut c_void) -> Ref,
        data: *mut c_void,
    ) -> Ref;
    fn CGEventGetIntegerValueField(event: Ref, field: u32) -> i64;
    fn CGEventGetFlags(event: Ref) -> u64;
    fn CGEventGetLocation(event: Ref) -> Point;
    fn CGEventKeyboardGetUnicodeString(event: Ref, max: usize, count: *mut usize, buffer: *mut u16);
    fn CGEventTapEnable(tap: Ref, enable: bool);
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: Ref;
    fn CFRelease(value: Ref);
    fn CFMachPortCreateRunLoopSource(allocator: Ref, port: Ref, order: isize) -> Ref;
    fn CFMachPortInvalidate(port: Ref);
    fn CFRunLoopGetCurrent() -> Ref;
    fn CFRunLoopAddSource(runloop: Ref, source: Ref, mode: Ref);
    fn CFRunLoopRemoveSource(runloop: Ref, source: Ref, mode: Ref);
    fn CFRunLoopRunInMode(mode: Ref, seconds: f64, once: bool) -> i32;
}
struct Native(Ref);
impl Drop for Native {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}
struct Listener {
    controller: Weak<Controller>,
    epoch: u64,
    window: WindowInfo,
    stopped: Arc<AtomicBool>,
    last_drag: Instant,
}
unsafe extern "C" fn callback(_: Ref, kind: u32, event: Ref, data: *mut c_void) -> Ref {
    if data.is_null() || event.is_null() {
        return event;
    }
    // Rust must never unwind through the WindowServer callback boundary.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let listener = unsafe { &mut *data.cast::<Listener>() };
        if listener.stopped.load(Ordering::SeqCst) {
            return;
        }
        if kind >= 0xffff_fffe {
            listener.stopped.store(true, Ordering::SeqCst);
            return;
        }
        let Some(controller) = listener.controller.upgrade() else {
            listener.stopped.store(true, Ordering::SeqCst);
            return;
        };
        if controller.check("local", listener.epoch).is_err() {
            listener.stopped.store(true, Ordering::SeqCst);
            return;
        }
        let Some(window) = super::super::windows().ok().and_then(|all| {
            all.into_iter().find(|w| {
                w.id == listener.window.id
                    && w.pid == listener.window.pid
                    && w.app == listener.window.app
            })
        }) else {
            listener.stopped.store(true, Ordering::SeqCst);
            return;
        };
        let Some(safe_text) = super::super::mac::recording_focus(&window) else {
            return;
        };
        // The OS tap already limits events to this PID. Reject synthesized
        // automation as well so replay never records itself.
        if unsafe { CGEventGetIntegerValueField(event, 41) } == std::process::id() as i64 {
            return;
        }
        let point = unsafe { CGEventGetLocation(event) };
        let inside = point.x >= window.x
            && point.x <= window.x + window.width
            && point.y >= window.y
            && point.y <= window.y + window.height;
        let action = match kind {
            1 | 2 | 3 | 4 | 6 | 7 | 25 | 26 | 27 => {
                if !inside {
                    return;
                }
                let pointer_kind = match kind {
                    1 | 3 | 25 => PointerKind::Down,
                    2 | 4 | 26 => PointerKind::Up,
                    _ => PointerKind::Drag,
                };
                if matches!(pointer_kind, PointerKind::Drag)
                    && listener.last_drag.elapsed() < Duration::from_millis(30)
                {
                    return;
                }
                listener.last_drag = Instant::now();
                let button = match kind {
                    1 | 2 | 6 => PointerButton::Left,
                    3 | 4 | 7 => PointerButton::Right,
                    _ => PointerButton::Middle,
                };
                Some(Action::Pointer {
                    pid: window.pid,
                    x: point.x,
                    y: point.y,
                    kind: pointer_kind,
                    button,
                })
            }
            22 => {
                if !inside {
                    return;
                }
                let lines =
                    unsafe { CGEventGetIntegerValueField(event, 11) }.clamp(-100, 100) as i32;
                if lines == 0 {
                    return;
                }
                Some(Action::Scroll {
                    pid: window.pid,
                    lines,
                })
            }
            10 => {
                // AX must positively identify a non-secure text field before
                // the event's Unicode payload is even queried.
                if !safe_text {
                    None
                } else {
                    let code = unsafe { CGEventGetIntegerValueField(event, 9) } as u16;
                    let flags = unsafe { CGEventGetFlags(event) };
                    let modifiers = modifiers(flags);
                    let named = named_key(code);
                    if let Some(key) = named.filter(|_| {
                        flags & ((1 << 20) | (1 << 18) | (1 << 19)) != 0
                            || matches!(code, 36 | 48 | 51 | 53 | 123 | 124 | 125 | 126)
                    }) {
                        Some(Action::Key {
                            pid: window.pid,
                            key: key.into(),
                            modifiers,
                        })
                    } else if flags & ((1 << 20) | (1 << 18) | (1 << 19)) != 0 {
                        None
                    } else {
                        let mut buffer = [0u16; 64];
                        let mut count = 0;
                        unsafe {
                            CGEventKeyboardGetUnicodeString(
                                event,
                                buffer.len(),
                                &mut count,
                                buffer.as_mut_ptr(),
                            )
                        };
                        if count == 0 || count > buffer.len() {
                            None
                        } else {
                            let text = String::from_utf16(&buffer[..count])
                                .ok()
                                .filter(|s| !s.chars().any(char::is_control));
                            text.map(|text| Action::TypeText {
                                pid: window.pid,
                                text,
                                secret: false,
                            })
                        }
                    }
                }
            }
            _ => return,
        };
        if !append(&controller, listener.epoch, &window, action) {
            listener.stopped.store(true, Ordering::SeqCst);
        }
    }));
    if result.is_err() {
        let listener = unsafe { &mut *data.cast::<Listener>() };
        listener.stopped.store(true, Ordering::SeqCst);
    }
    event
}
fn modifiers(flags: u64) -> Vec<String> {
    [
        (1 << 20, "cmd"),
        (1 << 18, "ctrl"),
        (1 << 19, "alt"),
        (1 << 17, "shift"),
    ]
    .into_iter()
    .filter(|(mask, _)| flags & mask != 0)
    .map(|(_, name)| name.into())
    .collect()
}
fn named_key(code: u16) -> Option<&'static str> {
    Some(match code {
        36 => "return",
        48 => "tab",
        49 => "space",
        51 => "delete",
        53 => "escape",
        123 => "left",
        124 => "right",
        125 => "down",
        126 => "up",
        0 => "a",
        8 => "c",
        9 => "v",
        7 => "x",
        6 => "z",
        1 => "s",
        3 => "f",
        _ => return None,
    })
}
pub(super) fn start(
    controller: Weak<Controller>,
    epoch: u64,
    window: WindowInfo,
) -> Result<Capture, String> {
    if !unsafe { CGPreflightListenEventAccess() } {
        return Err("Enable Input Monitoring for Monocode Preview in System Settings, then record again. Accessibility must also be enabled.".into());
    }
    let stopped = Arc::new(AtomicBool::new(false));
    let worker_stop = stopped.clone();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new().name("monocode-demonstration".into()).spawn(move||{
        let mut listener=Box::new(Listener{controller,epoch,window,stopped:worker_stop.clone(),last_drag:Instant::now()-Duration::from_secs(1)});
        let mask=[1u32,2,3,4,6,7,10,22,25,26,27].into_iter().fold(0,|mask,kind|mask|(1u64<<kind));
        let tap=Native(unsafe{CGEventTapCreateForPid(listener.window.pid,1,1,mask,callback,(&mut *listener as *mut Listener).cast())});
        if tap.0.is_null(){worker_stop.store(true,Ordering::SeqCst);let _=tx.send(Err("macOS did not allow the selected-app event listener. Enable Input Monitoring and Accessibility, then try again.".to_owned()));return;}
        let source=Native(unsafe{CFMachPortCreateRunLoopSource(ptr::null(),tap.0,0)});
        if source.0.is_null(){unsafe{CFMachPortInvalidate(tap.0)};worker_stop.store(true,Ordering::SeqCst);let _=tx.send(Err("Cannot create recording run loop".into()));return;}
        let runloop=unsafe{CFRunLoopGetCurrent()};
        unsafe{CFRunLoopAddSource(runloop,source.0,kCFRunLoopDefaultMode)};
        let _=tx.send(Ok(()));
        let deadline=Instant::now()+Duration::from_secs(30*60);
        while !worker_stop.load(Ordering::SeqCst) {
            if Instant::now()>=deadline { break; }
            if listener.controller.upgrade().is_none_or(|c|c.check("local",epoch).is_err()){break;}
            unsafe{CFRunLoopRunInMode(kCFRunLoopDefaultMode,0.05,true)};
        }
        worker_stop.store(true,Ordering::SeqCst);
        unsafe{CGEventTapEnable(tap.0,false);CFMachPortInvalidate(tap.0);CFRunLoopRemoveSource(runloop,source.0,kCFRunLoopDefaultMode)};
        // source and tap drop before callback data; invalidation guarantees no
        // callback can observe the box after this run loop exits.
        drop(source);drop(tap);drop(listener);
    }).map_err(|e|e.to_string())?;
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(Ok(())) => Ok(Capture { stopped }),
        Ok(Err(e)) => Err(e),
        Err(_) => {
            stopped.store(true, Ordering::SeqCst);
            Err("Recording setup timed out".into())
        }
    }
}
