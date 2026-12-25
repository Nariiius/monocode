//! Small native bindings. Every copied CF object has one owner and all remote
//! accessibility messages have a short timeout; traversal is time/size bounded.
use super::*;
use std::{ffi::c_void, ptr};
type Ref = *const c_void;
#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    width: f64,
    height: f64,
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(value: Ref);
    fn CFRetain(value: Ref) -> Ref;
    fn CFGetTypeID(value: Ref) -> usize;
    fn CFStringCreateWithBytes(
        allocator: Ref,
        bytes: *const u8,
        length: isize,
        encoding: u32,
        external: bool,
    ) -> Ref;
    fn CFStringGetTypeID() -> usize;
    fn CFStringGetLength(value: Ref) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(value: Ref, buffer: *mut u8, size: isize, encoding: u32) -> bool;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(value: Ref) -> isize;
    fn CFArrayGetValueAtIndex(value: Ref, index: isize) -> Ref;
    fn CFDictionaryGetValue(value: Ref, key: Ref) -> Ref;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(value: Ref, kind: i32, out: *mut c_void) -> bool;
    fn CFBooleanGetValue(value: Ref) -> bool;
    fn CFBooleanGetTypeID() -> usize;
}
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> Ref;
    fn AXUIElementCreateSystemWide() -> Ref;
    fn AXUIElementGetPid(element: Ref, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(element: Ref, seconds: f32) -> i32;
    fn AXUIElementCopyAttributeValue(element: Ref, name: Ref, out: *mut Ref) -> i32;
    fn AXUIElementCopyActionNames(element: Ref, out: *mut Ref) -> i32;
    fn AXUIElementPerformAction(element: Ref, action: Ref) -> i32;
    fn AXUIElementSetAttributeValue(element: Ref, name: Ref, value: Ref) -> i32;
    fn AXValueCreate(kind: i32, value: *const c_void) -> Ref;
    fn AXValueGetValue(value: Ref, kind: i32, out: *mut c_void) -> bool;
    fn AXValueGetTypeID() -> usize;
    fn AXUIElementGetTypeID() -> usize;
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGPreflightListenEventAccess() -> bool;
    fn CGEventKeyboardSetUnicodeString(event: Ref, length: usize, text: *const u16);
    fn CGWindowListCopyWindowInfo(options: u32, relative: u32) -> Ref;
    fn CGEventCreateMouseEvent(source: Ref, event_type: u32, point: Point, button: u32) -> Ref;
    fn CGEventPostToPid(pid: i32, event: Ref);
    fn CGEventCreateKeyboardEvent(source: Ref, key: u16, down: bool) -> Ref;
    fn CGEventSetFlags(event: Ref, flags: u64);
    fn CGEventCreateScrollWheelEvent2(
        source: Ref,
        units: u32,
        wheels: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> Ref;
}
struct Owned(Ref);
impl Owned {
    fn new(raw: Ref) -> Result<Self, String> {
        if raw.is_null() {
            Err("Native object unavailable".into())
        } else {
            Ok(Self(raw))
        }
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}
fn string(s: &str) -> Owned {
    Owned(unsafe {
        CFStringCreateWithBytes(ptr::null(), s.as_ptr(), s.len() as isize, 0x08000100, false)
    })
}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCreateImage(screen: Ref, options: u32, window_id: u32, image_option: u32)
        -> Ref;
}
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithURL(url: Ref, type_: Ref, count: usize, options: Ref) -> Ref;
    fn CGImageDestinationAddImage(destination: Ref, image: Ref, properties: Ref);
    fn CGImageDestinationFinalize(destination: Ref) -> bool;
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: Ref,
        path: *const u8,
        length: isize,
        is_dir: bool,
    ) -> Ref;
}

/// In-process window capture (no screencapture subprocess): the caller
/// process is MonoCode itself, so this runs under MonoCode's own
/// Screen Recording grant.
pub(super) fn screenshot(window: u32, path: &Path) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    unsafe {
        // kCGWindowListOptionIncludingWindow (1<<3),
        // kCGWindowImageBoundsIgnoreFraming (1<<0)
        let image = CGWindowListCreateImage(ptr::null(), 1 << 3, window, 1 << 0);
        if image.is_null() {
            return Err("Window capture returned no image".into());
        }
        let image = Owned(image);
        let path_bytes = path.as_os_str().as_bytes();
        let url = CFURLCreateFromFileSystemRepresentation(
            ptr::null(),
            path_bytes.as_ptr(),
            path_bytes.len() as isize,
            false,
        );
        if url.is_null() {
            return Err("Could not create capture URL".into());
        }
        let url = Owned(url);
        let png_type = string("public.png");
        let destination = CGImageDestinationCreateWithURL(url.0, png_type.0, 1, ptr::null());
        if destination.is_null() {
            return Err("Could not create PNG destination".into());
        }
        let destination = Owned(destination);
        CGImageDestinationAddImage(destination.0, image.0, ptr::null());
        if CGImageDestinationFinalize(destination.0) {
            Ok(())
        } else {
            Err("PNG encode failed".into())
        }
    }
}

fn text(raw: Ref) -> Option<String> {
    if raw.is_null() || unsafe { CFGetTypeID(raw) != CFStringGetTypeID() } {
        return None;
    }
    let size = unsafe { CFStringGetMaximumSizeForEncoding(CFStringGetLength(raw), 0x08000100) };
    if !(0..=64 * 1024).contains(&size) {
        return None;
    }
    let mut b = vec![0; size as usize + 1];
    if !unsafe { CFStringGetCString(raw, b.as_mut_ptr(), b.len() as isize, 0x08000100) } {
        return None;
    }
    let len = b.iter().position(|v| *v == 0).unwrap_or(b.len());
    b.truncate(len);
    String::from_utf8(b).ok()
}
fn number(raw: Ref) -> Option<f64> {
    if raw.is_null() || unsafe { CFGetTypeID(raw) != CFNumberGetTypeID() } {
        return None;
    }
    let mut value = 0f64;
    unsafe { CFNumberGetValue(raw, 13, &mut value as *mut _ as *mut c_void) }.then_some(value)
}
fn dictionary(raw: Ref, key: &str) -> Ref {
    if raw.is_null() || unsafe { CFGetTypeID(raw) != CFDictionaryGetTypeID() } {
        return ptr::null();
    }
    unsafe { CFDictionaryGetValue(raw, string(key).0) }
}
fn attribute(element: Ref, name: &str) -> Option<Owned> {
    // AX timeouts apply to this precise object, not its descendants (AX SDK).
    unsafe {
        AXUIElementSetMessagingTimeout(element, 0.25);
    }
    let mut out = ptr::null();
    if unsafe { AXUIElementCopyAttributeValue(element, string(name).0, &mut out) } != 0 {
        return None;
    }
    Owned::new(out).ok()
}
fn attr_text(element: Ref, name: &str) -> String {
    attribute(element, name)
        .and_then(|s| text(s.0))
        .unwrap_or_default()
}
fn children(element: Ref) -> Option<Owned> {
    attribute(element, "AXChildren").filter(|v| unsafe { CFGetTypeID(v.0) == CFArrayGetTypeID() })
}
fn boolean(element: Ref, name: &str, default: bool) -> bool {
    attribute(element, name)
        .filter(|v| unsafe { CFGetTypeID(v.0) == CFBooleanGetTypeID() })
        .map_or(default, |v| unsafe { CFBooleanGetValue(v.0) })
}
fn app(pid: i32) -> Result<Owned, String> {
    if !permissions().accessibility {
        return Err(
            "Enable Accessibility for Monocode Preview in System Settings, then retry.".into(),
        );
    }
    let app = Owned::new(unsafe { AXUIElementCreateApplication(pid) })?;
    unsafe {
        AXUIElementSetMessagingTimeout(app.0, 0.25);
    }
    Ok(app)
}
pub(super) fn permissions() -> Permissions {
    Permissions {
        accessibility: unsafe { AXIsProcessTrusted() },
        screen_recording: unsafe { CGPreflightScreenCaptureAccess() },
        input_monitoring: unsafe { CGPreflightListenEventAccess() },
        platform: "macOS".into(),
    }
}
pub(super) fn windows() -> Result<Vec<WindowInfo>, String> {
    // Only current on-screen windows, excluding desktop elements. Listing all
    // windows also returns old panels and hidden helper surfaces from macOS.
    let list = Owned::new(unsafe { CGWindowListCopyWindowInfo(1 | 16, 0) })?;
    if unsafe { CFGetTypeID(list.0) != CFArrayGetTypeID() } {
        return Err("Invalid native window list".into());
    }
    let n = unsafe { CFArrayGetCount(list.0) };
    let mut windows = vec![];
    for i in 0..n.min(3000) {
        let d = unsafe { CFArrayGetValueAtIndex(list.0, i) };
        let bounds = dictionary(d, "kCGWindowBounds");
        if bounds.is_null() {
            continue;
        }
        let layer = number(dictionary(d, "kCGWindowLayer")).unwrap_or(0.);
        let alpha = number(dictionary(d, "kCGWindowAlpha")).unwrap_or(1.);
        if layer != 0. || alpha <= 0. {
            continue;
        }
        let pid = number(dictionary(d, "kCGWindowOwnerPID")).unwrap_or(0.) as i32;
        let id = number(dictionary(d, "kCGWindowNumber")).unwrap_or(0.) as u32;
        let app = text(dictionary(d, "kCGWindowOwnerName")).unwrap_or_default();
        if pid <= 0 || id == 0 || app.is_empty() {
            continue;
        }
        let width = number(dictionary(bounds, "Width")).unwrap_or(0.);
        let height = number(dictionary(bounds, "Height")).unwrap_or(0.);
        if width < 40. || height < 30. {
            continue;
        }
        windows.push(WindowInfo {
            id,
            pid,
            app,
            title: text(dictionary(d, "kCGWindowName")).unwrap_or_default(),
            x: number(dictionary(bounds, "X")).unwrap_or(0.),
            y: number(dictionary(bounds, "Y")).unwrap_or(0.),
            width,
            height,
        });
    }
    Ok(windows)
}
fn fingerprint(element: Ref) -> (String, String, bool) {
    let role = attr_text(element, "AXRole");
    let title = attr_text(element, "AXTitle");
    let description = attr_text(element, "AXDescription");
    let label = if title.is_empty() { description } else { title };
    let secure = attr_text(element, "AXSubrole") == "AXSecureTextField";
    (role, label, secure)
}
fn geometry(element: Ref) -> Option<[f64; 4]> {
    let p = attribute(element, "AXPosition")?;
    let s = attribute(element, "AXSize")?;
    if unsafe { CFGetTypeID(p.0) != AXValueGetTypeID() || CFGetTypeID(s.0) != AXValueGetTypeID() } {
        return None;
    }
    let mut point = Point { x: 0., y: 0. };
    let mut size = Size {
        width: 0.,
        height: 0.,
    };
    if !unsafe { AXValueGetValue(p.0, 1, &mut point as *mut _ as *mut c_void) }
        || !unsafe { AXValueGetValue(s.0, 2, &mut size as *mut _ as *mut c_void) }
    {
        return None;
    }
    Some([point.x, point.y, size.width, size.height])
}
pub(super) fn inspect(pid: i32) -> Result<(Vec<Node>, HashMap<String, Reference>), String> {
    let root = app(pid)?;
    let start = Instant::now();
    let token = uuid::Uuid::new_v4().to_string();
    let mut nodes = vec![];
    let mut refs = HashMap::new();
    let mut stack = vec![(root, vec![], 0, false)];
    while let Some((element, path, depth, inherited_secure)) = stack.pop() {
        if nodes.len() >= 600 || start.elapsed() > Duration::from_secs(5) {
            break;
        }
        let (role, label, own_secure) = fingerprint(element.0);
        let secure = own_secure || inherited_secure;
        let id = format!("{token}:{}", nodes.len());
        let mut action_names = ptr::null();
        let mut actions = vec![];
        if unsafe { AXUIElementCopyActionNames(element.0, &mut action_names) } == 0 {
            if let Ok(a) = Owned::new(action_names) {
                if unsafe { CFGetTypeID(a.0) != CFArrayGetTypeID() } {
                    continue;
                }
                for i in 0..unsafe { CFArrayGetCount(a.0) }.min(30) {
                    if let Some(s) = text(unsafe { CFArrayGetValueAtIndex(a.0, i) }) {
                        actions.push(s);
                    }
                }
            }
        }
        let value = if secure {
            None
        } else {
            attribute(element.0, "AXValue")
                .and_then(|v| text(v.0))
                .map(|s| s.chars().take(2000).collect())
        };
        nodes.push(Node {
            id: id.clone(),
            role: role.clone(),
            label: if secure {
                "Secure control".into()
            } else {
                label.clone()
            },
            value,
            secure,
            enabled: boolean(element.0, "AXEnabled", true),
            depth,
            actions,
            bounds: geometry(element.0),
        });
        refs.insert(
            id,
            Reference {
                pid,
                path: path.clone(),
                role,
                label,
                secure,
                bounds: geometry(element.0),
            },
        );
        if depth < 18 {
            if let Some(children) = children(element.0) {
                let count = unsafe { CFArrayGetCount(children.0) }.min(600);
                for i in (0..count).rev() {
                    let child = unsafe { CFArrayGetValueAtIndex(children.0, i) };
                    if child.is_null() || unsafe { CFGetTypeID(child) != AXUIElementGetTypeID() } {
                        continue;
                    }
                    let child = Owned::new(unsafe { CFRetain(child) })?;
                    let mut path = path.clone();
                    path.push(i as usize);
                    stack.push((child, path, depth + 1, secure));
                }
            }
        }
    }
    Ok((nodes, refs))
}
fn resolve(reference: &Reference) -> Result<Owned, String> {
    let mut element = app(reference.pid)?;
    let mut inherited_secure = fingerprint(element.0).2;
    for index in &reference.path {
        let children = children(element.0).ok_or("Element no longer exists; inspect again")?;
        if *index >= unsafe { CFArrayGetCount(children.0) } as usize {
            return Err("Element moved; inspect again".into());
        }
        let child = unsafe { CFArrayGetValueAtIndex(children.0, *index as isize) };
        if child.is_null() || unsafe { CFGetTypeID(child) != AXUIElementGetTypeID() } {
            return Err("Element is no longer accessible".into());
        }
        element = Owned::new(unsafe { CFRetain(child) })?;
        inherited_secure |= fingerprint(element.0).2;
    }
    let (role, label, secure) = fingerprint(element.0);
    if role != reference.role
        || label != reference.label
        || ((secure || inherited_secure) && !reference.secure)
    {
        return Err("Element changed; inspect again before acting".into());
    }
    Ok(element)
}
fn result(code: i32) -> Result<(), String> {
    if code == 0 {
        Ok(())
    } else {
        Err(format!(
            "The application rejected the accessibility action (AX error {code}). Inspect again or use a supported control."
        ))
    }
}
pub(super) fn press(reference: &Reference) -> Result<(), String> {
    let element = resolve(reference)?;
    result(unsafe { AXUIElementPerformAction(element.0, string("AXPress").0) })
}
pub(super) fn set_text(reference: &Reference, text: &str) -> Result<(), String> {
    let element = resolve(reference)?;
    result(unsafe { AXUIElementSetAttributeValue(element.0, string("AXValue").0, string(text).0) })
}
pub(super) fn move_window(
    reference: &Reference,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    if reference.role != "AXWindow" {
        return Err("Select an AXWindow element to change window geometry".into());
    }
    let element = resolve(reference)?;
    let point = Point { x, y };
    let size = Size { width, height };
    let p = Owned::new(unsafe { AXValueCreate(1, &point as *const _ as *const c_void) })?;
    let s = Owned::new(unsafe { AXValueCreate(2, &size as *const _ as *const c_void) })?;
    result(unsafe { AXUIElementSetAttributeValue(element.0, string("AXPosition").0, p.0) })?;
    result(unsafe { AXUIElementSetAttributeValue(element.0, string("AXSize").0, s.0) })
}
pub(super) fn click(pid: i32, x: f64, y: f64) -> Result<(), String> {
    let _ = app(pid)?;
    for t in [1, 2] {
        let event =
            Owned::new(unsafe { CGEventCreateMouseEvent(ptr::null(), t, Point { x, y }, 0) })?;
        unsafe {
            CGEventPostToPid(pid, event.0);
        }
    }
    Ok(())
}
pub(super) fn key(pid: i32, key: &str, modifiers: &[String]) -> Result<(), String> {
    let _ = app(pid)?;
    let code=match key.to_ascii_lowercase().as_str(){"return"|"enter"=>36,"tab"=>48,"space"=>49,"delete"|"backspace"=>51,"escape"=>53,"left"=>123,"right"=>124,"down"=>125,"up"=>126,"a"=>0,"c"=>8,"v"=>9,"x"=>7,"z"=>6,"s"=>1,"f"=>3,_=>return Err("Use a named navigation key or A/C/V/X/Z/S/F; enter text through a selected accessibility field".into())};
    let mut flags = 0;
    for m in modifiers {
        flags |= match m.as_str() {
            "cmd" | "command" => 1 << 20,
            "ctrl" | "control" => 1 << 18,
            "alt" | "option" => 1 << 19,
            "shift" => 1 << 17,
            _ => return Err("Unknown keyboard modifier".into()),
        };
    }
    for down in [true, false] {
        let event = Owned::new(unsafe { CGEventCreateKeyboardEvent(ptr::null(), code, down) })?;
        unsafe {
            CGEventSetFlags(event.0, flags);
            CGEventPostToPid(pid, event.0);
        }
    }
    Ok(())
}
pub(super) fn scroll(pid: i32, lines: i32) -> Result<(), String> {
    let _ = app(pid)?;
    let event =
        Owned::new(unsafe { CGEventCreateScrollWheelEvent2(ptr::null(), 1, 1, lines, 0, 0) })?;
    unsafe {
        CGEventPostToPid(pid, event.0);
    }
    Ok(())
}

/// Return None outside the selected foreground window. A positive bool means
/// AX proved the focused keyboard control and all ancestors non-secure.
/// No AX values or control labels are read during this privacy check.
pub(super) fn recording_focus(window: &WindowInfo) -> Option<bool> {
    let system = Owned::new(unsafe { AXUIElementCreateSystemWide() }).ok()?;
    let focused = attribute(system.0, "AXFocusedApplication")?;
    let mut pid = 0;
    if unsafe { AXUIElementGetPid(focused.0, &mut pid) } != 0 || pid != window.pid {
        return None;
    }
    let focused_window = attribute(focused.0, "AXFocusedWindow")?;
    let title = attr_text(focused_window.0, "AXTitle");
    if title != window.title {
        return None;
    }
    // AX window numbers are not exposed by every app. Geometry plus title and
    // PID positively identifies the selected window; never rely on PID alone.
    let position = attribute(focused_window.0, "AXPosition")?;
    let size = attribute(focused_window.0, "AXSize")?;
    let mut point = Point { x: 0., y: 0. };
    let mut dimensions = Size {
        width: 0.,
        height: 0.,
    };
    if unsafe {
        CFGetTypeID(position.0) != AXValueGetTypeID() || CFGetTypeID(size.0) != AXValueGetTypeID()
    } || !unsafe { AXValueGetValue(position.0, 1, (&mut point as *mut Point).cast()) }
        || !unsafe { AXValueGetValue(size.0, 2, (&mut dimensions as *mut Size).cast()) }
    {
        return None;
    }
    if [
        point.x - window.x,
        point.y - window.y,
        dimensions.width - window.width,
        dimensions.height - window.height,
    ]
    .iter()
    .any(|n| !n.is_finite() || n.abs() > 3.)
    {
        return None;
    }
    let Some(mut control) = attribute(focused.0, "AXFocusedUIElement") else {
        return Some(false);
    };
    let role = attr_text(control.0, "AXRole");
    if !matches!(role.as_str(), "AXTextField" | "AXTextArea" | "AXComboBox") {
        return Some(false);
    }
    for _ in 0..24 {
        let role = attr_text(control.0, "AXRole");
        if role.is_empty()
            || attr_text(control.0, "AXSubrole") == "AXSecureTextField"
            || boolean(control.0, "AXProtectedContent", false)
        {
            return Some(false);
        }
        if role == "AXApplication" {
            return Some(true);
        }
        let Some(parent) = attribute(control.0, "AXParent") else {
            return Some(false);
        };
        control = parent;
    }
    Some(false)
}
pub(super) fn type_text(pid: i32, text: &str) -> Result<(), String> {
    let _ = app(pid)?;
    let units = text.encode_utf16().collect::<Vec<_>>();
    if units.len() > 4096 {
        return Err("Text exceeds 4096 UTF-16 units".into());
    }
    for down in [true, false] {
        let event = Owned::new(unsafe { CGEventCreateKeyboardEvent(ptr::null(), 0, down) })?;
        unsafe {
            CGEventKeyboardSetUnicodeString(event.0, units.len(), units.as_ptr());
            CGEventPostToPid(pid, event.0);
        }
    }
    Ok(())
}
pub(super) fn pointer(
    pid: i32,
    x: f64,
    y: f64,
    kind: PointerKind,
    button: PointerButton,
) -> Result<(), String> {
    let _ = app(pid)?;
    let (native_button, types) = match button {
        PointerButton::Left => (0, [1, 2, 6]),
        PointerButton::Right => (1, [3, 4, 7]),
        PointerButton::Middle => (2, [25, 26, 27]),
    };
    let native_type = types[match kind {
        PointerKind::Down => 0,
        PointerKind::Up => 1,
        PointerKind::Drag => 2,
    }];
    let event = Owned::new(unsafe {
        CGEventCreateMouseEvent(ptr::null(), native_type, Point { x, y }, native_button)
    })?;
    unsafe {
        CGEventPostToPid(pid, event.0);
    }
    Ok(())
}
