//! macOS backends: Accessibility (AX), synthesized Unicode key events, and
//! clipboard paste. None of them activates an application or window.

use std::ptr::NonNull;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::Duration;

use dint_core::InsertMethod;
use dint_plugin::{Result, TargetApp, TextInserter};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting, NSRunningApplication,
    NSWorkspace,
};
use objc2_application_services::{AXError, AXIsProcessTrusted, AXIsProcessTrustedWithOptions, AXUIElement};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString, CFType};
use objc2_core_graphics::{
    CGEvent, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGPreflightPostEventAccess,
};
use objc2_foundation::{NSArray, NSData, NSString};

use crate::{failed, same_window, utf16_chunks};

/// Upper bound for one AX round trip, so a hung target app cannot stall dictation.
const AX_TIMEOUT_SECS: f32 = 0.25;
const PASTE_RESTORE_DELAY: Duration = Duration::from_millis(300);
const KEY_RETURN: u16 = 36; // kVK_Return
const KEY_V: u16 = 9; // kVK_ANSI_V (physical key; layouts that move V are a known limitation)
const SECURE_SUBROLE: &str = "AXSecureTextField";

// ---------------------------------------------------------------- AX helpers

fn copy_attr(element: &AXUIElement, name: &'static str) -> Option<CFRetained<CFType>> {
    let attr = CFString::from_static_str(name);
    let mut value: *const CFType = std::ptr::null();
    let err = {
        // SAFETY: `value` is a valid out-pointer for the duration of the call.
        unsafe { element.copy_attribute_value(&attr, NonNull::from(&mut value)) }
    };
    if err != AXError::Success {
        return None;
    }
    // SAFETY: on success AX hands us a +1 retained CF object (Copy rule), which we adopt.
    NonNull::new(value.cast_mut()).map(|p| unsafe { CFRetained::from_raw(p) })
}

fn string_attr(element: &AXUIElement, name: &'static str) -> Option<String> {
    copy_attr(element, name)?.downcast::<CFString>().ok().map(|s| s.to_string())
}

fn element_pid(element: &AXUIElement) -> Option<i32> {
    let mut pid = 0;
    // SAFETY: `pid` is a valid out-pointer.
    let err = unsafe { element.pid(NonNull::from(&mut pid)) };
    (err == AXError::Success).then_some(pid)
}

fn focused_element() -> Option<CFRetained<AXUIElement>> {
    // SAFETY: no preconditions; returns a retained system-wide element.
    let system = unsafe { AXUIElement::new_system_wide() };
    // SAFETY: plain setter on a valid element. Applies to calls via this element.
    unsafe { system.set_messaging_timeout(AX_TIMEOUT_SECS) };
    let element = copy_attr(&system, "AXFocusedUIElement")?.downcast::<AXUIElement>().ok()?;
    // SAFETY: as above, so calls on the focused element are bounded too.
    unsafe { element.set_messaging_timeout(AX_TIMEOUT_SECS) };
    Some(element)
}

fn is_secure(element: &AXUIElement) -> bool {
    string_attr(element, "AXSubrole").as_deref() == Some(SECURE_SUBROLE)
        || string_attr(element, "AXRole").as_deref() == Some(SECURE_SUBROLE)
}

fn is_settable(element: &AXUIElement, name: &'static str) -> bool {
    let attr = CFString::from_static_str(name);
    let mut settable: u8 = 0;
    // SAFETY: `settable` is a valid out-pointer (AX `Boolean` is an unsigned char).
    let err = unsafe { element.is_attribute_settable(&attr, NonNull::from(&mut settable)) };
    err == AXError::Success && settable != 0
}

fn own_pid() -> i32 {
    std::process::id() as i32
}

fn bundle_id_of(pid: i32) -> Option<String> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?
        .bundleIdentifier()
        .map(|s| s.to_string())
}

/// Frontmost app as (pid, bundle id or `pid:N`, localized name). Cheap: no AX
/// round trip. Relies on the host's main run loop keeping NSWorkspace current
/// (true for Tauri/AppKit hosts).
fn frontmost() -> Option<(i32, String, Option<String>)> {
    autoreleasepool(|_| {
        let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
        let pid = app.processIdentifier();
        let id = app.bundleIdentifier().map(|s| s.to_string()).unwrap_or_else(|| format!("pid:{pid}"));
        Some((pid, id, app.localizedName().map(|s| s.to_string())))
    })
}

fn focused_window_title(pid: i32) -> Option<String> {
    if pid <= 0 || !accessibility_trusted(false) {
        return None;
    }
    // SAFETY: creating an application element has no preconditions beyond a pid value.
    let app = unsafe { AXUIElement::new_application(pid) };
    // SAFETY: plain setter on a valid element.
    unsafe { app.set_messaging_timeout(AX_TIMEOUT_SECS) };
    let window = copy_attr(&app, "AXFocusedWindow")?.downcast::<AXUIElement>().ok()?;
    string_attr(&window, "AXTitle").filter(|t| !t.is_empty())
}

/// Refuse when our own app is frontmost or the frontmost app is not `target`.
fn check_frontmost(target: &TargetApp) -> Result<()> {
    let (pid, id, _) = frontmost().ok_or_else(|| failed("no frontmost application"))?;
    if pid == own_pid() {
        return Err(failed("the host app itself is focused; refusing to type into it"));
    }
    if !target.id.is_empty() && id != target.id {
        return Err(failed(format!("focus moved from {} to {id}", target.id)));
    }
    Ok(())
}

pub(crate) fn focused_target() -> Option<TargetApp> {
    let (pid, id, name) = frontmost()?;
    Some(TargetApp { id, name, window_title: focused_window_title(pid), url_host: None })
}

pub(crate) fn accessibility_trusted(prompt: bool) -> bool {
    if !prompt {
        // SAFETY: no preconditions.
        return unsafe { AXIsProcessTrusted() };
    }
    // SAFETY: kAXTrustedCheckOptionPrompt is a CFString constant from
    // ApplicationServices, and the dictionary maps CFString -> CFBoolean as documented.
    unsafe {
        let key: &CFString = objc2_application_services::kAXTrustedCheckOptionPrompt;
        let options = CFDictionary::<CFString, CFBoolean>::from_slices(&[key], &[CFBoolean::new(true)]);
        AXIsProcessTrustedWithOptions(Some(options.as_opaque()))
    }
}

pub(crate) fn secure_field_focused() -> bool {
    focused_element().is_some_and(|e| is_secure(&e))
}

// ---------------------------------------------------------------- Accessibility

/// Sets `AXSelectedText` on the focused element: replaces the selection or
/// inserts at the caret. Some apps (Electron, terminals) accept the call but
/// ignore it; the host learns per app which method works.
pub(crate) struct Accessibility;

impl Accessibility {
    fn writable_focus(target: &TargetApp) -> Option<CFRetained<AXUIElement>> {
        if !accessibility_trusted(false) {
            return None;
        }
        let element = focused_element()?;
        let pid = element_pid(&element)?;
        if pid == own_pid() || is_secure(&element) || !is_settable(&element, "AXSelectedText") {
            return None;
        }
        if !target.id.is_empty() && bundle_id_of(pid).as_deref() != Some(target.id.as_str()) {
            return None;
        }
        Some(element)
    }
}

impl TextInserter for Accessibility {
    fn method(&self) -> InsertMethod {
        InsertMethod::Accessibility
    }

    fn available(&self, target: &TargetApp) -> bool {
        Self::writable_focus(target).is_some()
    }

    fn insert(&self, target: &TargetApp, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let element = Self::writable_focus(target)
            .ok_or_else(|| failed("focused element is not a writable, non-secure field of the target"))?;
        let attr = CFString::from_static_str("AXSelectedText");
        let value = CFString::from_str(text);
        // SAFETY: valid element, attribute name and CFString value (the documented type).
        let err = unsafe { element.set_attribute_value(&attr, &value) };
        if err != AXError::Success {
            return Err(failed(format!("AXSelectedText rejected (AXError {})", err.0)));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------- Keystrokes

fn event_source() -> Result<CFRetained<CGEventSource>> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .ok_or_else(|| failed("CGEventSource unavailable"))
}

/// Post a key down/up pair. Flags are set explicitly so a held push-to-talk
/// modifier cannot turn typed text into shortcuts.
fn post_key(source: &CGEventSource, keycode: u16, flags: CGEventFlags, units: &[u16]) -> Result<()> {
    debug_assert!(units.len() <= 20);
    for down in [true, false] {
        let event = CGEvent::new_keyboard_event(Some(source), keycode, down)
            .ok_or_else(|| failed("could not create keyboard event"))?;
        CGEvent::set_flags(Some(&event), flags);
        if !units.is_empty() {
            // SAFETY: pointer and length describe a live slice of at most 20 UTF-16 units.
            unsafe { CGEvent::keyboard_set_unicode_string(Some(&event), units.len() as _, units.as_ptr()) };
        }
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    }
    Ok(())
}

/// Synthesized Unicode key events (≤ 20 UTF-16 units each) to the HID tap.
/// Newlines are sent as Return. Blocked by Secure Event Input.
pub(crate) struct Keystrokes;

impl Keystrokes {
    pub(crate) fn new() -> Self {
        Self
    }
}

impl TextInserter for Keystrokes {
    fn method(&self) -> InsertMethod {
        InsertMethod::Keystrokes
    }

    fn available(&self, target: &TargetApp) -> bool {
        CGPreflightPostEventAccess() && !secure_field_focused() && check_frontmost(target).is_ok()
    }

    fn insert(&self, target: &TargetApp, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        check_frontmost(target)?;
        if secure_field_focused() {
            return Err(failed("secure text field focused"));
        }
        let source = event_source()?;
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                post_key(&source, KEY_RETURN, CGEventFlags::empty(), &[])?;
            }
            for units in utf16_chunks(line) {
                post_key(&source, 0, CGEventFlags::empty(), &units)?;
            }
        }
        Ok(())
    }
}

/// One Return key press, with the same checks as [`Keystrokes::insert`], plus: when `target`
/// names a window, the frontmost app's focused window must still have that title.
pub(crate) fn press_enter(target: &TargetApp) -> Result<()> {
    if !CGPreflightPostEventAccess() {
        return Err(failed("no permission to post key events (Accessibility)"));
    }
    check_frontmost(target)?;
    if target.window_title.is_some() {
        let pid = frontmost().map(|(pid, _, _)| pid).unwrap_or(0);
        let title = focused_window_title(pid);
        if !same_window(target.window_title.as_deref(), title.as_deref()) {
            return Err(failed("focus moved to another window"));
        }
    }
    if secure_field_focused() {
        return Err(failed("secure text field focused"));
    }
    let source = event_source()?;
    post_key(&source, KEY_RETURN, CGEventFlags::empty(), &[])
}

// ---------------------------------------------------------------- Paste

type Snapshot = Vec<Vec<(String, Vec<u8>)>>;

/// Pending clipboard restore; the next paste waits for it so snapshots never overlap.
static RESTORE: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

fn snapshot(pb: &NSPasteboard) -> Snapshot {
    let Some(items) = pb.pasteboardItems() else { return Vec::new() };
    items
        .to_vec()
        .into_iter()
        .map(|item| {
            item.types()
                .to_vec()
                .into_iter()
                .filter_map(|ty| item.dataForType(&ty).map(|d| (ty.to_string(), d.to_vec())))
                .collect()
        })
        .collect()
}

fn restore(saved: Snapshot, expected_change_count: isize) {
    autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        if pb.changeCount() != expected_change_count {
            tracing::debug!("clipboard changed after paste; not restoring");
            return;
        }
        pb.clearContents();
        let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = saved
            .iter()
            .map(|types| {
                let item = NSPasteboardItem::new();
                for (ty, data) in types {
                    item.setData_forType(&NSData::with_bytes(data), &NSString::from_str(ty));
                }
                ProtocolObject::from_retained(item)
            })
            .collect();
        if !items.is_empty() && !pb.writeObjects(&NSArray::from_retained_slice(&items)) {
            tracing::warn!("could not restore clipboard");
        }
    });
}

/// Save clipboard, put text on it (marked transient/concealed for clipboard
/// managers), press Cmd+V, restore ~300 ms later on a background thread
/// unless the user copied something in the meantime.
pub(crate) struct Paste;

impl TextInserter for Paste {
    fn method(&self) -> InsertMethod {
        InsertMethod::Paste
    }

    fn available(&self, target: &TargetApp) -> bool {
        CGPreflightPostEventAccess() && !secure_field_focused() && check_frontmost(target).is_ok()
    }

    fn insert(&self, target: &TargetApp, text: &str) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let mut pending = RESTORE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = pending.take() {
            let _ = handle.join();
        }
        check_frontmost(target)?;
        if secure_field_focused() {
            return Err(failed("secure text field focused"));
        }
        let source = event_source()?;
        let (saved, change_count) = autoreleasepool(|_| {
            let pb = NSPasteboard::generalPasteboard();
            let saved = snapshot(&pb);
            pb.clearContents();
            // SAFETY: reading an immutable framework constant.
            let string_type = unsafe { NSPasteboardTypeString };
            let ok = pb.setString_forType(&NSString::from_str(text), string_type);
            for marker in ["org.nspasteboard.TransientType", "org.nspasteboard.ConcealedType"] {
                pb.setString_forType(&NSString::from_str(""), &NSString::from_str(marker));
            }
            (ok.then_some(saved), pb.changeCount())
        });
        let Some(saved) = saved else {
            return Err(failed("could not write to the clipboard"));
        };
        let posted = post_key(&source, KEY_V, CGEventFlags::MaskCommand, &[]);
        *pending = Some(std::thread::spawn(move || {
            std::thread::sleep(PASTE_RESTORE_DELAY);
            restore(saved, change_count);
        }));
        posted
    }
}
