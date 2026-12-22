//! Paste once into the original foreground app. Keep a validated, capture-time
//! Accessibility or typing destination only for unsafe clipboard snapshots or
//! when paste is disabled. Never retry uncertain writes or send Return.
//! See `docs/COMPATIBILITY_PASTE.md`.
use core_foundation::base::{CFEqual, CFRelease, CFRetain, CFTypeRef, TCFType};
use core_foundation::string::{CFString, CFStringRef};
use core_graphics::event::{CGEvent, CGEventFlags};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use std::ffi::c_void;

#[repr(C)]
#[derive(Default)]
struct ProcessSerialNumber {
    high: u32,
    low: u32,
}
#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetFrontProcess(process: *mut ProcessSerialNumber) -> i16;
    fn GetProcessPID(process: *const ProcessSerialNumber, pid: *mut i32) -> i32;
    fn IsSecureEventInputEnabled() -> u8;
}

type AX = *const c_void;
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCreateSystemWide() -> AX;
    fn AXUIElementCreateApplication(pid: i32) -> AX;
    fn AXUIElementCopyAttributeValue(e: AX, key: CFStringRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementSetAttributeValue(e: AX, key: CFStringRef, value: CFTypeRef) -> i32;
    fn AXUIElementIsAttributeSettable(e: AX, key: CFStringRef, out: *mut u8) -> i32;
    fn AXUIElementGetPid(e: AX, pid: *mut i32) -> i32;
    fn AXUIElementSetMessagingTimeout(e: AX, seconds: f32) -> i32;
}

#[derive(Debug)]
struct Object(CFTypeRef);
// AX objects are immutable CF proxy references; all operations here are synchronous.
unsafe impl Send for Object {}
unsafe impl Sync for Object {}
impl Clone for Object {
    fn clone(&self) -> Self {
        unsafe { Self(CFRetain(self.0)) }
    }
}
impl Drop for Object {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) }
    }
}
impl PartialEq for Object {
    fn eq(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.0, other.0) != 0 }
    }
}
impl Object {
    fn get(&self, key: &str) -> Result<Self, String> {
        let mut value = std::ptr::null();
        let status = unsafe {
            AXUIElementCopyAttributeValue(
                self.0,
                CFString::new(key).as_concrete_TypeRef(),
                &mut value,
            )
        };
        if status == 0 && !value.is_null() {
            Ok(Self(value))
        } else {
            Err(format!(
                "Accessibility attribute unavailable ({key}, {status})"
            ))
        }
    }
}

/// Per-recording delivery options captured at key-down.
#[derive(Clone, Debug, Default)]
pub struct Compatibility {
    clipboard_paste: bool,
    /// Foreground app instance at key-down; the paste route requires the same
    /// instance at capture.
    key_down: Option<Foreground>,
}

impl Compatibility {
    /// Read the foreground app only for recordings with paste enabled.
    pub fn at_key_down(compatibility_paste: bool) -> Self {
        Self::decide(compatibility_paste, foreground)
    }

    fn decide(compatibility_paste: bool, read: impl FnOnce() -> Option<Foreground>) -> Self {
        if !compatibility_paste {
            return Self::default();
        }
        Self {
            clipboard_paste: true,
            key_down: read(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct AppIdentity {
    bundle: String,
    launched: u64,
}

/// A foreground process and its app instance, read without Accessibility.
#[derive(Clone, Debug, PartialEq)]
struct Foreground {
    pid: i32,
    /// `None` when macOS has no app record for the process; the pid alone
    /// then binds the destination.
    app: Option<AppIdentity>,
}

/// The external foreground app instance, read synchronously at key-down. Uses
/// process and LaunchServices state only: no Accessibility or keyboard-layout calls.
fn foreground() -> Option<Foreground> {
    foreground_of(&Mac)
}

pub(crate) fn frontmost_pid() -> Option<i32> {
    Mac.frontmost_pid()
}

fn foreground_of(backend: &impl Backend) -> Option<Foreground> {
    let pid = external_frontmost(backend).ok()?;
    let app = backend.app_identity(pid);
    Some(Foreground { pid, app })
}

// A small seam keeps capture/delivery decisions testable without querying macOS
// or sending events. Missing attributes differ from an AX timeout/permission error.
trait Backend {
    type Native: Clone + std::fmt::Debug;
    type Saved;
    type Lease;
    fn frontmost_pid(&self) -> Option<i32>;
    fn own_pid(&self) -> i32;
    fn secure_input(&self) -> bool;
    /// `Ok(None)` only when macOS reports no value (kAXErrorNoValue) for the
    /// focused element at both the system-wide and the foreground-app query;
    /// every other AX status (unsupported, permission, timeout) is `Err`.
    fn focus_state(&self) -> Result<Option<Focus<Self::Native>>, String>;
    fn focus(&self) -> Result<Focus<Self::Native>, String> {
        self.focus_state()?
            .ok_or_else(|| "No focused destination; use recovery text".into())
    }
    fn native_writable(&self, native: &Self::Native) -> Result<bool, String>;
    fn validate_native(&self, native: &Self::Native) -> Result<(), String>;
    fn write_native(&self, native: &Self::Native, text: &str) -> Result<(), String>;
    fn type_text(&self, pid: i32, text: &str) -> Result<(), String>;

    // Compatibility paste primitives. The snapshot and the lease are each
    // bound to their own clipboard generation (change count).
    /// `None` when macOS has no running-app record for `pid`.
    fn app_identity(&self, pid: i32) -> Option<AppIdentity>;
    fn input_held(&self) -> bool;
    fn paste_key(&self) -> Option<u16>;
    fn snapshot_clipboard(&self) -> Result<Option<Self::Saved>, String>;
    /// Replaces only the snapshotted generation. `Err(None)`: clipboard not
    /// touched. `Err(Some(lease))`: cleared, but the write failed.
    fn write_clipboard(
        &self,
        text: &str,
        saved: &Self::Saved,
    ) -> Result<Self::Lease, Option<Self::Lease>>;
    fn clipboard_requested(&self, lease: &Self::Lease) -> bool;
    fn notify_miss(&self, lease: &mut Self::Lease);
    fn invalidate_clipboard(&self, lease: &Self::Lease);
    fn owns_clipboard(&self, lease: &Self::Lease) -> bool;
    /// Whether the offer's request deadline has passed.
    fn clipboard_expired(&self, lease: &Self::Lease) -> bool;
    /// Prepares every representation, then restores only while `lease` owns
    /// the clipboard.
    fn restore_clipboard(&self, lease: &Self::Lease, saved: Self::Saved) -> Restore;
    fn post_paste(&self, pid: i32, key: u16) -> Result<(), String>;
    fn defer_cleanup(&self, lease: Self::Lease, saved: Self::Saved, stage: Stage);
    fn cleanup_pending(&self) -> bool;
    fn take_cleanup(&self) -> Option<(Self::Lease, Self::Saved, Stage)>;
}

struct Focus<N> {
    pid: i32,
    secure: bool,
    role: AxRole,
    native: Option<N>,
}

/// Coarse role class of the focused element, from the role already read at capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub enum AxRole {
    #[serde(rename = "AXTextField")]
    TextField,
    #[serde(rename = "AXTextArea")]
    TextArea,
    #[serde(rename = "AXWebArea")]
    WebArea,
    #[serde(rename = "AXSecureTextField")]
    SecureTextField,
    #[default]
    #[serde(rename = "other")]
    Other,
}

/// Content-free description of how a delivery was routed. Built only from
/// metadata captured before the write; never holds transcript or field text.
/// A successful insert means the delivery API call was accepted by the app,
/// not that the text was verified as received or visible.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct RouteDiagnostics {
    /// Selected route, updated on fallback. None when capture was refused.
    pub route: Option<&'static str>,
    pub ax_role: Option<AxRole>,
    pub native_target: bool,
    /// "true"/"false" from the AXSelectedText settable query, "error" if the
    /// query failed, "not_queried" when there was no native selection target.
    pub writable: &'static str,
    pub secure: bool,
    /// Existing refusal/failure message (never contains transcript text).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
enum Destination<N> {
    Accessibility(N),
    Keystrokes(i32),
    // A readable AX selection is still useful as a guard when its setter is
    // unsupported. Do not weaken it to the process-only fallback.
    GuardedKeystrokes(N, i32),
    Paste {
        pid: i32,
        app: Option<AppIdentity>,
        fallback: Option<Box<Self>>,
    },
    /// Greta's own onboarding practice box. Delivered as an in-app event: never
    /// an AX write, keystroke or paste into Greta itself.
    Internal(Internal),
}

/// An in-app destination owned by Greta (only the setup practice step). The
/// sink decides whether it is still the armed, focused destination.
pub trait InternalSink: Send + Sync {
    fn validate(&self) -> Result<(), String>;
    fn deliver(&self, text: &str) -> Result<(), String>;
}

#[derive(Clone)]
pub struct Internal(std::sync::Arc<dyn InternalSink>);
impl std::fmt::Debug for Internal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Internal")
    }
}

impl<N: Clone + std::fmt::Debug> Destination<N> {
    #[cfg(test)]
    fn capture(
        backend: &impl Backend<Native = N>,
        compatibility: Compatibility,
    ) -> Result<(Self, i32), String> {
        Self::capture_with(backend, compatibility, &mut RouteDiagnostics::default())
    }

    fn capture_with(
        backend: &impl Backend<Native = N>,
        compatibility: Compatibility,
        diag: &mut RouteDiagnostics,
    ) -> Result<(Self, i32), String> {
        diag.writable = "not_queried";
        let result = Self::capture_inner(backend, compatibility, diag);
        match &result {
            Ok((destination, _)) => diag.route = Some(destination.route()),
            Err(e) => diag.error = Some(e.clone()),
        }
        result
    }

    fn route(&self) -> &'static str {
        match self {
            Self::Accessibility(_) => "accessibility",
            Self::GuardedKeystrokes(..) => "guarded_keystrokes",
            Self::Keystrokes(_) => "process_keystrokes",
            Self::Paste { .. } => "compatibility_paste",
            Self::Internal(_) => "setup_practice",
        }
    }

    fn capture_inner(
        backend: &impl Backend<Native = N>,
        compatibility: Compatibility,
        diag: &mut RouteDiagnostics,
    ) -> Result<(Self, i32), String> {
        let frontmost = backend.frontmost_pid();
        let focus = backend.focus_state();
        if let Ok(Some(focus)) = &focus {
            diag.ax_role = Some(focus.role);
            diag.secure = focus.secure;
            diag.native_target = focus.native.is_some();
            if focus.secure {
                return Err("Focus an editable, non-password text field".into());
            }
        }
        if compatibility.clipboard_paste {
            let started = compatibility
                .key_down
                .ok_or("Missing key-down app instance")?;
            if frontmost != Some(started.pid) || foreground_of(backend).as_ref() != Some(&started) {
                return Err("Destination changed since key-down; use recovery text".into());
            }
            if backend.secure_input() {
                diag.secure = true;
                return Err("Secure input is active; transcript retained for recovery".into());
            }
            let Foreground { pid, app } = started;
            // Missing/failed AX queries cannot authorize a fallback, but a
            // clipboard paste does not need a selection or a writable setter.
            let fallback = if let Ok(Some(focus)) = focus {
                let foreign = focus.pid != pid;
                let captured = Self::capture_focused(backend, focus, frontmost, diag);
                // A helper process or non-activating panel owns the field. A
                // chord to the foreground app could land elsewhere, so write
                // to the captured element as with paste off.
                if foreign {
                    return captured;
                }
                captured.ok().map(|(route, _)| Box::new(route))
            } else {
                None
            };
            if diag.secure || external_frontmost(backend)? != pid || backend.secure_input() {
                return Err("Destination changed during capture".into());
            }
            return Ok((Self::Paste { pid, app, fallback }, pid));
        }
        Self::capture_focused(
            backend,
            focus?.ok_or("No focused destination; use recovery text")?,
            frontmost,
            diag,
        )
    }

    fn capture_focused(
        backend: &impl Backend<Native = N>,
        focus: Focus<N>,
        frontmost: Option<i32>,
        diag: &mut RouteDiagnostics,
    ) -> Result<(Self, i32), String> {
        let pid = focus.pid;
        if pid <= 0 || pid == backend.own_pid() {
            return Err("No external destination; use recovery text".into());
        }
        let native = focus.native;
        let writable = native
            .as_ref()
            .map(|native| backend.native_writable(native))
            .transpose()
            .inspect_err(|_| diag.writable = "error")?;
        if let Some(w) = writable {
            diag.writable = if w { "true" } else { "false" };
        }
        let writable = writable.unwrap_or(false);
        let destination = match native {
            Some(native) if writable => Self::Accessibility(native),
            native => {
                if frontmost != Some(pid) || external_frontmost(backend)? != pid {
                    return Err("Destination changed during capture".into());
                }
                if backend.secure_input() {
                    diag.secure = true;
                    return Err("Secure input is active; transcript retained for recovery".into());
                }
                match native {
                    Some(native) => Self::GuardedKeystrokes(native, pid),
                    None => Self::Keystrokes(pid),
                }
            }
        };
        Ok((destination, pid))
    }

    fn validate(&self, backend: &impl Backend<Native = N>) -> Result<(), String> {
        match self {
            Self::Accessibility(native) => backend.validate_native(native),
            Self::Keystrokes(pid) => validate_keystrokes(backend, *pid),
            Self::GuardedKeystrokes(native, pid) => {
                backend.validate_native(native)?;
                validate_keystrokes(backend, *pid)
            }
            Self::Paste { pid, app, .. } => validate_paste(backend, *pid, app.as_ref()),
            Self::Internal(sink) => sink.0.validate(),
        }
    }

    #[cfg(test)]
    fn insert(&self, backend: &impl Backend<Native = N>, text: &str) -> Result<(), String> {
        self.insert_routed(backend, text, &mut None)
    }

    fn insert_routed(
        &self,
        backend: &impl Backend<Native = N>,
        text: &str,
        route: &mut Option<&'static str>,
    ) -> Result<(), String> {
        *route = Some(self.route());
        if text.is_empty() {
            return Ok(());
        }
        self.validate(backend)?;
        match self {
            Self::Accessibility(native) => backend.write_native(native, text),
            Self::Keystrokes(pid) | Self::GuardedKeystrokes(_, pid) => {
                backend.type_text(*pid, &flatten_newlines(text))
            }
            Self::Paste { pid, app, fallback } => {
                let flat = flatten_newlines(text);
                paste(backend, *pid, app.as_ref(), &flat, || {
                    let fallback = fallback
                        .as_ref()
                        .ok_or("Clipboard unavailable and no safe fallback; use recovery text")?;
                    fallback.insert_routed(backend, &flat, route)
                })
            }
            Self::Internal(sink) => sink.0.deliver(text),
        }
    }
}

impl RouteDiagnostics {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// Same app instance still frontmost, secure input off, and any focused element
/// that has appeared belongs to that app and is not a password field.
/// No app is ever activated.
fn validate_paste(
    backend: &impl Backend,
    pid: i32,
    app: Option<&AppIdentity>,
) -> Result<(), String> {
    let changed = || "Destination changed; transcript retained for recovery".to_string();
    if external_frontmost(backend)? != pid || backend.app_identity(pid).as_ref() != app {
        return Err(changed());
    }
    if backend.secure_input() {
        return Err("Secure input is active; transcript retained for recovery".into());
    }
    if let Ok(Some(focus)) = backend.focus_state() {
        if focus.pid != pid || focus.secure {
            return Err(
                "Destination unavailable or secure; transcript retained for recovery".into(),
            );
        }
    }
    // AX queries can block; recheck the foreground process and secure input.
    if external_frontmost(backend)? != pid || backend.app_identity(pid).as_ref() != app {
        return Err(changed());
    }
    if backend.secure_input() {
        return Err("Secure input is active; transcript retained for recovery".into());
    }
    Ok(())
}

/// One Cmd+V attempt. Returns `Ok` once the chord is posted: macOS gives no
/// receipt, so success means "sent", never "inserted". Every refusal before the
/// chord leaves the clipboard as it was (restored only while still owned).
fn paste<B: Backend>(
    backend: &B,
    pid: i32,
    app: Option<&AppIdentity>,
    text: &str,
    fallback: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let held = "Keys are held; release them and use recovery text";
    let ready = |key: u16| -> Result<(), String> {
        validate_paste(backend, pid, app)?;
        if backend.input_held() {
            return Err(held.into());
        }
        if backend.paste_key() != Some(key) {
            return Err("Keyboard layout changed; transcript retained for recovery".into());
        }
        Ok(())
    };
    let key = backend
        .paste_key()
        // Exclude Return and keypad Enter even on a custom layout.
        .filter(|key| !matches!(key, 0x24 | 0x4c))
        .ok_or("Keyboard layout has no Command-V key; use recovery text")?;
    if backend.input_held() {
        return Err(held.into());
    }
    // An earlier paste is still settling; its snapshot and the transcript it
    // offered must not be mixed with this one.
    if backend.cleanup_pending() {
        return Err("Previous paste is still settling; transcript retained for recovery".into());
    }
    let saved = backend.snapshot_clipboard()?;
    // Only an unsafe snapshot may switch routes, never a changed clipboard,
    // a failed write or a posted chord.
    let Some(saved) = saved else {
        ready(key)?;
        return fallback();
    };
    // Revalidate after the (possibly slow) snapshot, before publishing.
    ready(key)?;
    let lease = match backend.write_clipboard(text, &saved) {
        Ok(lease) => lease,
        Err(lease) => {
            if let Some(lease) = lease {
                finish_paste(backend, lease, saved);
            }
            return Err(
                "Clipboard write failed or clipboard changed; transcript retained for recovery"
                    .into(),
            );
        }
    };
    // Revalidate after the clipboard work; ownership is checked last so the
    // window for a concurrent copy is as short as possible.
    let checked = ready(key).and_then(|()| {
        if backend.clipboard_expired(&lease) {
            Err("Paste offer expired before the chord; transcript retained for recovery".into())
        } else if backend.owns_clipboard(&lease) {
            Ok(())
        } else {
            Err("Clipboard changed before paste; transcript retained for recovery".into())
        }
    });
    if let Err(e) = checked.and_then(|()| backend.post_paste(pid, key)) {
        finish_paste(backend, lease, saved);
        return Err(e);
    }
    backend.defer_cleanup(lease, saved, Stage::Offered);
    Ok(())
}

/// Restore after either the reader's grace period or the longer delay
/// for an unrequested, withdrawn offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stage {
    Offered,
    Requested,
    Withdrawn,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Restore {
    Restored,
    /// Someone copied after Greta's write; that copy is never overwritten.
    LeftUserCopy,
    /// The clipboard was cleared but the restore write failed.
    WriteFailed,
}

/// One step of the cleanup state machine, run from a main run-loop timer.
/// Returns `None` when it scheduled the grace step.
fn cleanup<B: Backend>(
    backend: &B,
    mut lease: B::Lease,
    saved: B::Saved,
    stage: Stage,
) -> Option<Restore> {
    if stage != Stage::Offered {
        return Some(finish_paste(backend, lease, saved));
    }
    // Serialize withdrawal with the last possible provider callback.
    backend.invalidate_clipboard(&lease);
    let next = if backend.clipboard_requested(&lease) {
        Stage::Requested
    } else {
        backend.notify_miss(&mut lease);
        Stage::Withdrawn
    };
    backend.defer_cleanup(lease, saved, next);
    None
}

fn finish_paste<B: Backend>(backend: &B, lease: B::Lease, saved: B::Saved) -> Restore {
    backend.invalidate_clipboard(&lease);
    let requested = backend.clipboard_requested(&lease);
    let restore = backend.restore_clipboard(&lease, saved);
    // Diagnostic only: a clipboard utility can also request the data.
    log::info!(
        "compatibility_paste_cleanup {}",
        serde_json::json!({
            "data_requested": requested,
            "restore": format!("{restore:?}"),
            "previous_clipboard_restored": restore == Restore::Restored,
        })
    );
    restore
}

/// On orderly exit, restore immediately while still owned.
pub(crate) fn finish_pending_paste() {
    if objc2::MainThreadMarker::new().is_some() {
        settle_pending(&Mac);
    }
}

fn settle_pending<B: Backend>(backend: &B) -> Option<Restore> {
    let (lease, saved, _) = backend.take_cleanup()?;
    Some(finish_paste(backend, lease, saved))
}

fn external_frontmost(backend: &impl Backend) -> Result<i32, String> {
    backend
        .frontmost_pid()
        .filter(|pid| *pid > 0 && *pid != backend.own_pid())
        .ok_or_else(|| "No external foreground destination; use recovery text".into())
}

fn validate_keystrokes(backend: &impl Backend, pid: i32) -> Result<(), String> {
    if external_frontmost(backend)? != pid {
        return Err("Destination changed; transcript retained for recovery".into());
    }
    let focus = backend.focus()?;
    if focus.pid != pid || focus.secure || backend.secure_input() {
        return Err("Destination unavailable or secure; transcript retained for recovery".into());
    }
    // AX queries can block; recheck the foreground process after querying focus.
    if external_frontmost(backend)? != pid {
        return Err("Destination changed; transcript retained for recovery".into());
    }
    Ok(())
}

pub(crate) fn flatten_newlines(text: &str) -> String {
    // Collapse each run of line separators (including CRLF/blank paragraphs) to
    // one space. Other spacing and Unicode remain intact. Control characters are
    // also neutralized so a literal transcript cannot send terminal controls.
    let mut flattened = String::with_capacity(text.len());
    let mut separator = false;
    for ch in text.chars() {
        if ch.is_control() || matches!(ch, '\u{2028}' | '\u{2029}') {
            if !separator {
                flattened.push(' ');
            }
            separator = true;
        } else {
            flattened.push(ch);
            separator = false;
        }
    }
    flattened
}

// CGEvent Unicode text is limited to short strings. Count UTF-16 code units,
// not UTF-8 bytes or scalar values, so supplementary characters remain intact.
fn unicode_chunks(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let mut units = 0;
        let mut end = 0;
        for (index, ch) in text.char_indices() {
            units += ch.len_utf16();
            if units > 20 {
                break;
            }
            end = index + ch.len_utf8();
        }
        let (chunk, rest) = text.split_at(end);
        text = rest;
        Some(chunk)
    })
}

#[derive(Clone, Debug)]
pub struct Target {
    destination: Destination<NativeTarget>,
    pub pid: i32,
    diagnostics: RouteDiagnostics,
    /// When false (tap mode), an Accessibility destination is written even if
    /// focus moved away, provided the captured element still exists, belongs
    /// to the same app and accepts AXSelectedText.
    pub follow_focus: bool,
}
impl Target {
    pub fn capture(compatibility: Compatibility) -> Result<Self, String> {
        require_main_thread()?;
        let mut diagnostics = RouteDiagnostics::default();
        match Destination::capture_with(&Mac, compatibility, &mut diagnostics) {
            Ok((destination, pid)) => Ok(Self {
                destination,
                pid,
                diagnostics,
                follow_focus: true,
            }),
            Err(e) => {
                log::info!("insertion_route {}", diagnostics.to_json());
                Err(e)
            }
        }
    }
    /// Route metadata recorded at capture; content-free.
    pub fn diagnostics(&self) -> RouteDiagnostics {
        self.diagnostics.clone()
    }
    /// Greta's own onboarding practice box, chosen by the caller instead of an
    /// external capture. No Accessibility, keystroke or clipboard work happens.
    pub fn internal(sink: std::sync::Arc<dyn InternalSink>) -> Self {
        let destination = Destination::Internal(Internal(sink));
        let diagnostics = RouteDiagnostics {
            route: Some(destination.route()),
            writable: "not_queried",
            ..Default::default()
        };
        Self {
            destination,
            pid: Mac.own_pid(),
            diagnostics,
            follow_focus: true,
        }
    }
    /// The compatibility paste route has no insertion receipt.
    pub fn sends_unconfirmed(&self) -> bool {
        matches!(self.destination, Destination::Paste { .. })
    }
    pub fn validate(&self) -> Result<(), String> {
        require_main_thread()?;
        match &self.destination {
            Destination::Accessibility(native) if !self.follow_focus => native.validate_detached(),
            destination => destination.validate(&Mac),
        }
    }
    pub fn insert(&self, text: &str, diag: &mut RouteDiagnostics) -> Result<(), String> {
        require_main_thread()?;
        match &self.destination {
            // Tap mode: write to the captured element even if focus moved. It
            // never sends a key event, so it cannot land in another app.
            Destination::Accessibility(native) if !self.follow_focus => {
                diag.route = Some(self.destination.route());
                if text.is_empty() {
                    return Ok(());
                }
                native.validate_detached()?;
                native.write(text)
            }
            destination => destination.insert_routed(&Mac, text, &mut diag.route),
        }
    }
}

#[derive(Clone, Debug)]
struct NativeTarget {
    element: Object,
    selection: Object,
    pid: i32,
}
impl NativeTarget {
    fn validate(&self) -> Result<(), String> {
        let focus = Mac.focus()?;
        let now = focus
            .native
            .filter(|_| !focus.secure)
            .ok_or("Destination is no longer a non-password text field")?;
        if self.pid != now.pid || self.element != now.element || self.selection != now.selection {
            return Err("Destination or cursor changed; transcript retained for recovery".into());
        }
        Ok(())
    }
    /// Tap mode: the captured element need not be focused, but it must still
    /// exist in the same process and secure input must be off.
    fn validate_detached(&self) -> Result<(), String> {
        if Mac.secure_input() {
            return Err("Secure input is active; transcript retained for recovery".into());
        }
        let mut pid = 0;
        if unsafe { AXUIElementGetPid(self.element.0, &mut pid) } != 0 || pid != self.pid {
            return Err("Destination no longer exists; transcript retained for recovery".into());
        }
        Ok(())
    }
    pub fn insert(&self, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        self.validate()?;
        self.write(text)
    }
    fn write(&self, text: &str) -> Result<(), String> {
        let key = CFString::new("AXSelectedText");
        let mut writable = 0;
        if unsafe {
            AXUIElementIsAttributeSettable(self.element.0, key.as_concrete_TypeRef(), &mut writable)
        } != 0
            || writable == 0
        {
            return Err(
                "Destination does not support safe native insertion; use recovery text".into(),
            );
        }
        if Mac.secure_input() {
            return Err("Secure input is active; transcript retained for recovery".into());
        }
        // Write directly to the captured element, not whichever app receives a key event.
        let status = unsafe {
            AXUIElementSetAttributeValue(
                self.element.0,
                key.as_concrete_TypeRef(),
                CFString::new(text).as_CFTypeRef(),
            )
        };
        if status == 0 {
            Ok(())
        } else {
            Err(format!(
                "Native insertion failed ({status}); inspect destination before recovery"
            ))
        }
    }
}

struct Mac;
impl Backend for Mac {
    type Native = NativeTarget;
    type Saved = crate::clipboard::Saved;
    type Lease = crate::clipboard::Lease;

    fn frontmost_pid(&self) -> Option<i32> {
        // Query live process state even during a delivery task: AppKit's
        // running-application properties may refresh only on run-loop turns.
        let mut process = ProcessSerialNumber::default();
        let mut pid = 0;
        (unsafe { GetFrontProcess(&mut process) } == 0
            && unsafe { GetProcessPID(&process, &mut pid) } == 0)
            .then_some(pid)
    }
    fn own_pid(&self) -> i32 {
        std::process::id() as i32
    }
    fn secure_input(&self) -> bool {
        unsafe { IsSecureEventInputEnabled() != 0 }
    }
    fn focus_state(&self) -> Result<Option<Focus<NativeTarget>>, String> {
        let system = Object(unsafe { AXUIElementCreateSystemWide() });
        unsafe {
            AXUIElementSetMessagingTimeout(system.0, 0.2);
        }
        let Some(element) = focused_element(
            || system.lookup("AXFocusedUIElement"),
            || self.frontmost_pid(),
            self.own_pid(),
            |pid| {
                let app = Object(unsafe { AXUIElementCreateApplication(pid) });
                unsafe {
                    AXUIElementSetMessagingTimeout(app.0, 0.2);
                }
                app.lookup("AXFocusedUIElement")
            },
        )?
        else {
            return Ok(None);
        };
        unsafe {
            AXUIElementSetMessagingTimeout(element.0, 0.2);
        }
        // An error reading one attribute must not mask a password signal
        // from the other, even when AX cannot identify the owner.
        let role = element.get("AXRole");
        let subrole = element.optional("AXSubrole");
        if role.as_ref().is_ok_and(|r| equals(r, "AXSecureTextField"))
            || matches!(&subrole, Ok(Some(r)) if equals(r, "AXSecureTextField"))
        {
            return Ok(Some(Focus {
                pid: 0,
                secure: true,
                role: AxRole::SecureTextField,
                native: None,
            }));
        }
        let role = role?;
        subrole?;
        let mut pid = 0;
        if unsafe { AXUIElementGetPid(element.0, &mut pid) } != 0 {
            return Err("Cannot identify destination".into());
        }
        let native = if ["AXTextField", "AXTextArea"]
            .iter()
            .any(|r| equals(&role, r))
        {
            element
                .optional("AXSelectedTextRange")?
                .map(|selection| NativeTarget {
                    element,
                    selection,
                    pid,
                })
        } else {
            None
        };
        let role = [
            ("AXTextField", AxRole::TextField),
            ("AXTextArea", AxRole::TextArea),
            ("AXWebArea", AxRole::WebArea),
            ("AXSecureTextField", AxRole::SecureTextField),
        ]
        .into_iter()
        .find(|(name, _)| equals(&role, name))
        .map_or(AxRole::Other, |(_, r)| r);
        Ok(Some(Focus {
            pid,
            secure: false,
            role,
            native,
        }))
    }
    fn native_writable(&self, native: &NativeTarget) -> Result<bool, String> {
        let mut writable = 0;
        let status = unsafe {
            AXUIElementIsAttributeSettable(
                native.element.0,
                CFString::new("AXSelectedText").as_concrete_TypeRef(),
                &mut writable,
            )
        };
        match status {
            0 => Ok(writable != 0),
            -25205 => Ok(false), // kAXErrorAttributeUnsupported
            _ => Err(format!(
                "Cannot query native insertion capability ({status})"
            )),
        }
    }
    fn validate_native(&self, native: &NativeTarget) -> Result<(), String> {
        native.validate()
    }
    fn write_native(&self, native: &NativeTarget, text: &str) -> Result<(), String> {
        native.insert(text)
    }
    fn type_text(&self, pid: i32, text: &str) -> Result<(), String> {
        let source = CGEventSource::new(CGEventSourceStateID::Private)
            .map_err(|_| "Cannot create typing event source")?;
        // Stay within CGEvent's short Unicode string limit without splitting a
        // surrogate pair. Virtual key 0 is not Return. Posting to the captured
        // pid also avoids redirecting queued events to another app.
        for chunk in unicode_chunks(text) {
            let event = CGEvent::new_keyboard_event(source.clone(), 0, true)
                .map_err(|_| "Cannot create typing event; inspect destination before recovery")?;
            event.set_string(chunk);
            event.set_flags(CGEventFlags::CGEventFlagNull);
            validate_keystrokes(self, pid)?;
            event.post_to_pid(pid);
        }
        Ok(())
    }
    fn app_identity(&self, pid: i32) -> Option<AppIdentity> {
        crate::clipboard::app_identity(pid)
            .map(|(bundle, launched)| AppIdentity { bundle, launched })
    }
    fn input_held(&self) -> bool {
        crate::clipboard::input_held()
    }
    fn paste_key(&self) -> Option<u16> {
        crate::clipboard::paste_key()
    }
    fn snapshot_clipboard(&self) -> Result<Option<Self::Saved>, String> {
        crate::clipboard::snapshot()
    }
    fn write_clipboard(
        &self,
        text: &str,
        saved: &Self::Saved,
    ) -> Result<Self::Lease, Option<Self::Lease>> {
        crate::clipboard::write(text, saved)
    }
    fn clipboard_requested(&self, lease: &Self::Lease) -> bool {
        crate::clipboard::requested(lease)
    }
    fn notify_miss(&self, lease: &mut Self::Lease) {
        crate::clipboard::notify_miss(lease);
    }
    fn invalidate_clipboard(&self, lease: &Self::Lease) {
        crate::clipboard::invalidate(lease)
    }
    fn owns_clipboard(&self, lease: &Self::Lease) -> bool {
        crate::clipboard::owns(lease)
    }
    fn clipboard_expired(&self, lease: &Self::Lease) -> bool {
        crate::clipboard::expired(lease)
    }
    fn restore_clipboard(&self, lease: &Self::Lease, saved: Self::Saved) -> Restore {
        crate::clipboard::restore(lease, saved)
    }
    fn post_paste(&self, pid: i32, key: u16) -> Result<(), String> {
        crate::clipboard::post_paste(pid, key, || {
            !self.input_held() && !self.secure_input() && self.frontmost_pid() == Some(pid)
        })
    }
    fn defer_cleanup(&self, lease: Self::Lease, saved: Self::Saved, stage: Stage) {
        crate::clipboard::defer(lease, saved, stage, |lease, saved, stage| {
            cleanup(&Mac, lease, saved, stage);
        });
    }
    fn cleanup_pending(&self) -> bool {
        crate::clipboard::has_deferred()
    }
    fn take_cleanup(&self) -> Option<(Self::Lease, Self::Saved, Stage)> {
        crate::clipboard::take_deferred()
    }
}

/// Result of one AX attribute query that did not fail outright.
#[derive(Debug, PartialEq)]
enum Lookup<E> {
    Value(E),
    /// kAXErrorAttributeUnsupported (-25205).
    Unsupported,
    /// kAXErrorNoValue (-25212).
    NoValue,
}

/// Some apps (e.g. Electron/Chromium hosts) report no system-wide focused element
/// while answering the same query on their application element. Only that
/// no-value/unsupported case falls back, only to the live external foreground
/// process, and only if it is still foreground afterwards. Errors fail closed.
///
/// `Ok(None)` means both queries reported kAXErrorNoValue for the same, still
/// foreground, external process. Both missing focus and errors preclude
/// native/typing fallback, but neither is required for clipboard paste.
fn focused_element<E>(
    system: impl FnOnce() -> Result<Lookup<E>, String>,
    frontmost: impl Fn() -> Option<i32>,
    own_pid: i32,
    app: impl FnOnce(i32) -> Result<Lookup<E>, String>,
) -> Result<Option<E>, String> {
    let system = match system()? {
        Lookup::Value(element) => return Ok(Some(element)),
        other => other,
    };
    let missing = "No focused destination; use recovery text";
    let pid = frontmost()
        .filter(|&pid| pid > 0 && pid != own_pid)
        .ok_or(missing)?;
    let found = app(pid)?;
    if frontmost() != Some(pid) {
        return Err("Destination changed during capture".into());
    }
    match (system, found) {
        (_, Lookup::Value(element)) => Ok(Some(element)),
        (Lookup::NoValue, Lookup::NoValue) => Ok(None),
        _ => Err(missing.into()),
    }
}

fn equals(value: &Object, text: &str) -> bool {
    unsafe { CFEqual(value.0, CFString::new(text).as_CFTypeRef()) != 0 }
}

impl Object {
    fn lookup(&self, key: &str) -> Result<Lookup<Self>, String> {
        let mut value = std::ptr::null();
        let status = unsafe {
            AXUIElementCopyAttributeValue(
                self.0,
                CFString::new(key).as_concrete_TypeRef(),
                &mut value,
            )
        };
        match status {
            0 if !value.is_null() => Ok(Lookup::Value(Self(value))),
            // kAXErrorAttributeUnsupported / kAXErrorNoValue: not a usable text
            // target. Permission errors, timeouts, and invalid elements fail closed.
            -25205 => Ok(Lookup::Unsupported),
            -25212 => Ok(Lookup::NoValue),
            _ => Err(format!(
                "Accessibility attribute unavailable ({key}, {status})"
            )),
        }
    }
    fn optional(&self, key: &str) -> Result<Option<Self>, String> {
        Ok(match self.lookup(key)? {
            Lookup::Value(value) => Some(value),
            Lookup::Unsupported | Lookup::NoValue => None,
        })
    }
}

fn require_main_thread() -> Result<(), String> {
    objc2::MainThreadMarker::new()
        .map(|_| ())
        .ok_or_else(|| "Insertion requires the main thread".into())
}

/// Dispatch before acquiring the session lock. Carbon foreground/secure-input
/// checks run on the main thread; waiting while holding that lock would deadlock
/// against a main-thread hotkey/cancel callback. No keyboard-layout calls occur.
pub(crate) fn on_main_thread<T: Send + 'static>(
    app: &tauri::AppHandle,
    task: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    if objc2::MainThreadMarker::new().is_some() {
        return task();
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = tx.send(task());
    })
    .map_err(|e| format!("Cannot schedule insertion: {e}"))?;
    rx.recv().map_err(|_| "Insertion task unavailable")?
}

pub fn type_text(app: &tauri::AppHandle, text: &str) -> Result<(), String> {
    let text = text.to_owned();
    on_main_thread(app, move || {
        Target::capture(Compatibility::default())?.insert(&text, &mut RouteDiagnostics::default())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clipboard::{cleanup_delay, Offer, REQUEST_DEADLINE_SECONDS};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    const OFF: Compatibility = Compatibility {
        clipboard_paste: false,
        key_down: None,
    };
    /// Paste enabled, with the foreground app instance read at key-down.
    fn on(backend: &Fake) -> Compatibility {
        Compatibility {
            clipboard_paste: true,
            key_down: foreground_of(backend),
        }
    }

    /// A snapshot: its change count and contents.
    type FakeSaved = (u64, String);

    /// In-memory clipboard: `change` is the pasteboard change count; a lease
    /// or snapshot is the change count of its generation.
    #[derive(Default)]
    struct Clip {
        change: u64,
        contents: String,
        /// Greta's item on the clipboard, backed by the production offer.
        offer: Option<Rc<Offer>>,
        /// Transcript the provider already supplied for Greta's item; macOS
        /// serves it to later readers without asking the provider again.
        materialized: Option<String>,
        restorable: bool,
    }

    /// Greta's write: its change count and the offer behind its provider.
    type FakeLease = (u64, Rc<Offer>);

    struct Fake {
        frontmost: Cell<Option<i32>>,
        focus_pid: Cell<i32>,
        native: Cell<Option<u8>>,
        secure: Cell<bool>,
        secure_input: Cell<bool>,
        focus_error: Cell<bool>,
        stale: Cell<bool>,
        write_error: Cell<bool>,
        writable: Cell<bool>,
        capability_error: Cell<bool>,
        role: Cell<AxRole>,
        writes: RefCell<Vec<String>>,
        typed: RefCell<Vec<String>>,
        focus_absent: Cell<bool>,
        identity: RefCell<Option<AppIdentity>>,
        held: Cell<bool>,
        key: Cell<Option<u16>>,
        clip: RefCell<Clip>,
        write_fails: Cell<bool>,
        post_fails: Cell<bool>,
        write_prep_fails: Cell<bool>,
        misses: Cell<u32>,
        posted: RefCell<Vec<(i32, u16)>>,
        pending: RefCell<Option<(FakeLease, FakeSaved, Stage)>>,
        /// Fake clock: `start` plus the time the cleanup timers have advanced.
        start: Instant,
        elapsed: Cell<Duration>,
        /// Run after the snapshot / after the clipboard write, standing in for
        /// state that changes meanwhile (app switch, held key, copy, ...).
        after_snapshot: Cell<Option<fn(&Fake)>>,
        after_write: Cell<Option<fn(&Fake)>>,
    }
    fn teams() -> AppIdentity {
        AppIdentity {
            bundle: "com.microsoft.teams2".into(),
            launched: 1,
        }
    }
    impl Default for Fake {
        fn default() -> Self {
            Self {
                frontmost: Cell::new(Some(42)),
                focus_pid: Cell::new(42),
                native: Cell::new(None),
                secure: Cell::new(false),
                secure_input: Cell::new(false),
                focus_error: Cell::new(false),
                stale: Cell::new(false),
                write_error: Cell::new(false),
                writable: Cell::new(true),
                capability_error: Cell::new(false),
                role: Cell::new(AxRole::Other),
                writes: RefCell::default(),
                typed: RefCell::default(),
                focus_absent: Cell::new(false),
                identity: RefCell::new(Some(teams())),
                held: Cell::new(false),
                key: Cell::new(Some(9)),
                clip: RefCell::new(Clip {
                    change: 1,
                    contents: "user copy".into(),
                    restorable: true,
                    ..Default::default()
                }),
                write_fails: Cell::new(false),
                post_fails: Cell::new(false),
                write_prep_fails: Cell::new(false),
                misses: Cell::new(0),
                posted: RefCell::default(),
                pending: RefCell::default(),
                start: Instant::now(),
                elapsed: Cell::new(Duration::ZERO),
                after_snapshot: Cell::new(None),
                after_write: Cell::new(None),
            }
        }
    }
    impl Fake {
        fn paste_ready() -> Self {
            let backend = Self::default();
            backend.focus_absent.set(true);
            backend
        }
        /// Another process copies something.
        fn user_copies(&self, text: &str) {
            let mut clip = self.clip.borrow_mut();
            clip.change += 1;
            clip.contents = text.into();
            clip.offer = None;
            clip.materialized = None;
        }
        fn now(&self) -> Instant {
            self.start + self.elapsed.get()
        }
        fn advance(&self, by: Duration) {
            self.elapsed.set(self.elapsed.get() + by);
        }
        /// Any reader (the destination or a clipboard utility) reads plain
        /// text now. Greta's item asks the provider only on the first read;
        /// otherwise the clipboard returns what it holds.
        fn read(&self) -> Option<String> {
            let mut clip = self.clip.borrow_mut();
            let Some(offer) = clip.offer.clone() else {
                return Some(clip.contents.clone());
            };
            if clip.materialized.is_none() {
                clip.materialized = offer.supply(self.now());
            }
            clip.materialized.clone()
        }
        /// Fire the pending timer step at its scheduled time, if any.
        /// `Some(None)`: the step scheduled the grace step.
        fn run_cleanup(&self) -> Option<Option<Restore>> {
            let (lease, saved, stage) = self.take_cleanup()?;
            self.advance(cleanup_delay(stage, &lease.1, self.now()));
            Some(cleanup(self, lease, saved, stage))
        }
    }
    impl Backend for Fake {
        type Native = u8;
        type Saved = FakeSaved;
        type Lease = FakeLease;
        fn frontmost_pid(&self) -> Option<i32> {
            self.frontmost.get()
        }
        fn own_pid(&self) -> i32 {
            7
        }
        fn secure_input(&self) -> bool {
            self.secure_input.get()
        }
        fn focus_state(&self) -> Result<Option<Focus<u8>>, String> {
            if self.focus_error.get() {
                return Err("AX unavailable".into());
            }
            if self.focus_absent.get() {
                return Ok(None);
            }
            Ok(Some(Focus {
                pid: self.focus_pid.get(),
                secure: self.secure.get(),
                role: self.role.get(),
                native: self.native.get(),
            }))
        }
        fn native_writable(&self, _: &u8) -> Result<bool, String> {
            if self.capability_error.get() {
                Err("AX capability query timed out".into())
            } else {
                Ok(self.writable.get())
            }
        }
        fn validate_native(&self, _: &u8) -> Result<(), String> {
            if self.stale.get() {
                Err("stale".into())
            } else {
                Ok(())
            }
        }
        fn write_native(&self, _: &u8, text: &str) -> Result<(), String> {
            self.writes.borrow_mut().push(text.into());
            if !self.writable.get() {
                Err("setter unsupported".into())
            } else if self.write_error.get() {
                Err("uncertain write".into())
            } else {
                Ok(())
            }
        }
        fn type_text(&self, _: i32, text: &str) -> Result<(), String> {
            self.typed.borrow_mut().push(text.into());
            if self.write_error.get() {
                Err("partial typing".into())
            } else {
                Ok(())
            }
        }
        fn app_identity(&self, pid: i32) -> Option<AppIdentity> {
            (Some(pid) == self.frontmost.get())
                .then(|| self.identity.borrow().clone())
                .flatten()
        }
        fn input_held(&self) -> bool {
            self.held.get()
        }
        fn paste_key(&self) -> Option<u16> {
            self.key.get()
        }
        fn snapshot_clipboard(&self) -> Result<Option<FakeSaved>, String> {
            let saved = {
                let clip = self.clip.borrow();
                if !clip.restorable {
                    return Ok(None);
                }
                (clip.change, clip.contents.clone())
            };
            if let Some(hook) = self.after_snapshot.get() {
                hook(self);
            }
            Ok(Some(saved))
        }
        fn write_clipboard(
            &self,
            text: &str,
            saved: &(u64, String),
        ) -> Result<FakeLease, Option<FakeLease>> {
            let deadline = self.now() + Duration::from_secs_f64(REQUEST_DEADLINE_SECONDS);
            let offer = Rc::new(Offer::new(text, deadline));
            let lease = {
                let mut clip = self.clip.borrow_mut();
                if self.write_prep_fails.get() || clip.change != saved.0 {
                    return Err(None);
                }
                clip.change += 1;
                clip.contents = String::new();
                clip.materialized = None;
                if !self.write_fails.get() {
                    clip.offer = Some(offer.clone());
                }
                (clip.change, offer)
            };
            if let Some(hook) = self.after_write.get() {
                hook(self);
            }
            if self.write_fails.get() {
                Err(Some(lease))
            } else {
                Ok(lease)
            }
        }
        fn clipboard_requested(&self, lease: &FakeLease) -> bool {
            lease.1.requested()
        }
        fn notify_miss(&self, _: &mut FakeLease) {
            self.misses.set(self.misses.get() + 1);
        }
        fn invalidate_clipboard(&self, lease: &FakeLease) {
            lease.1.withdraw();
        }
        fn owns_clipboard(&self, lease: &FakeLease) -> bool {
            self.clip.borrow().change == lease.0
        }
        fn clipboard_expired(&self, lease: &FakeLease) -> bool {
            lease.1.expired(self.now())
        }
        fn restore_clipboard(&self, lease: &FakeLease, saved: (u64, String)) -> Restore {
            let mut clip = self.clip.borrow_mut();
            if clip.change != lease.0 {
                return Restore::LeftUserCopy;
            }
            clip.change += 1;
            clip.offer = None;
            clip.materialized = None;
            clip.contents = saved.1;
            Restore::Restored
        }
        fn post_paste(&self, pid: i32, key: u16) -> Result<(), String> {
            if self.post_fails.get() {
                return Err("cannot create event".into());
            }
            self.posted.borrow_mut().push((pid, key));
            Ok(())
        }
        fn defer_cleanup(&self, lease: FakeLease, saved: (u64, String), stage: Stage) {
            assert!(self.pending.replace(Some((lease, saved, stage))).is_none());
        }
        fn cleanup_pending(&self) -> bool {
            self.pending.borrow().is_some()
        }
        fn take_cleanup(&self) -> Option<(FakeLease, FakeSaved, Stage)> {
            self.pending.take()
        }
    }

    #[test]
    fn readable_selection_without_setter_uses_typing_without_attempting_ax_write() {
        let backend = Fake::default();
        backend.native.set(Some(1));
        backend.writable.set(false);
        let (target, _) = Destination::capture(&backend, OFF).unwrap();
        target.insert(&backend, "hello\nworld").unwrap();
        assert_eq!(*backend.typed.borrow(), ["hello world"]);
        assert!(backend.writes.borrow().is_empty());
    }

    #[test]
    fn unsupported_setter_keeps_selection_foreground_and_secure_guards() {
        for condition in 0..7 {
            let backend = Fake::default();
            backend.native.set(Some(1));
            backend.writable.set(false);
            let (target, _) = Destination::capture(&backend, OFF).unwrap();
            match condition {
                0 => backend.stale.set(true), // other field or moved caret in same app
                1 => backend.frontmost.set(Some(43)),
                2 => backend.secure.set(true),
                3 => backend.secure_input.set(true),
                4 => backend.focus_error.set(true),
                5 => backend.focus_pid.set(43),
                _ => backend.frontmost.set(None),
            }
            assert!(
                target.insert(&backend, "text").is_err(),
                "condition {condition}"
            );
            assert!(backend.writes.borrow().is_empty());
            assert!(backend.typed.borrow().is_empty());
        }
    }

    #[test]
    fn losing_native_setter_after_capture_never_switches_routes() {
        let backend = Fake::default();
        backend.native.set(Some(1));
        let (target, _) = Destination::capture(&backend, OFF).unwrap();
        backend.writable.set(false);
        assert!(target.insert(&backend, "text").is_err());
        assert!(backend.typed.borrow().is_empty());
    }

    #[test]
    fn native_capability_query_failure_does_not_authorize_typing() {
        let backend = Fake::default();
        backend.native.set(Some(1));
        backend.capability_error.set(true);
        assert!(Destination::capture(&backend, OFF).is_err());
        assert!(backend.typed.borrow().is_empty());
    }

    #[test]
    fn native_target_preserves_multiline_and_never_uses_keystrokes() {
        let backend = Fake::default();
        backend.native.set(Some(1));
        // An AX element may belong to an app's helper process. The native path
        // continues using its captured element/pid/selection validation.
        backend.frontmost.set(Some(100));
        let (target, pid) = Destination::capture(&backend, OFF).unwrap();
        assert_eq!(pid, 42);
        assert!(matches!(target, Destination::Accessibility(1)));
        target.insert(&backend, "a\nb").unwrap();
        assert_eq!(*backend.writes.borrow(), ["a\nb"]);
        assert!(backend.typed.borrow().is_empty());
    }

    #[test]
    fn stale_native_and_uncertain_write_never_fall_back() {
        for stale in [false, true] {
            let backend = Fake::default();
            backend.native.set(Some(1));
            let (target, _) = Destination::capture(&backend, OFF).unwrap();
            backend.native.set(None);
            backend.stale.set(stale);
            backend.write_error.set(true);
            assert!(target.insert(&backend, "text").is_err());
            assert_eq!(backend.writes.borrow().len(), usize::from(!stale));
            assert!(backend.typed.borrow().is_empty());
        }
    }

    #[test]
    fn unsupported_focus_uses_captured_pid_and_flattened_text() {
        let backend = Fake::default();
        let (target, pid) = Destination::capture(&backend, OFF).unwrap();
        assert_eq!(pid, 42);
        assert!(matches!(target, Destination::Keystrokes(42)));
        target
            .insert(&backend, "First\r\n\n• second\n• third")
            .unwrap();
        assert_eq!(*backend.typed.borrow(), ["First • second • third"]);
        assert!(backend.writes.borrow().is_empty());
    }

    #[test]
    fn capture_rejects_missing_foreground_self_secure_or_unknown_focus() {
        for condition in 0..7 {
            let backend = Fake::default();
            match condition {
                0 => backend.frontmost.set(None),
                1 => {
                    backend.frontmost.set(Some(7));
                    backend.focus_pid.set(7);
                }
                2 => backend.secure.set(true),
                3 => backend.secure_input.set(true),
                4 => backend.focus_error.set(true),
                5 => backend.frontmost.set(Some(43)),
                _ => backend.focus_pid.set(0),
            }
            assert!(
                Destination::capture(&backend, OFF).is_err(),
                "condition {condition}"
            );
        }
    }

    // Reproduces the logged failure: system-wide AXFocusedUIElement has no value
    // (-25212) while the foreground app element still reports its focused field.
    #[test]
    fn missing_system_focus_uses_live_foreground_application_focus() {
        let queried = Cell::new(None);
        let element = focused_element(
            || Ok(Lookup::NoValue),
            || Some(42),
            7,
            |pid| {
                queried.set(Some(pid));
                Ok(Lookup::Value("field"))
            },
        );
        assert_eq!(element, Ok(Some("field")));
        assert_eq!(queried.get(), Some(42));
    }

    #[test]
    fn system_focus_is_used_without_application_query() {
        let element = focused_element(
            || Ok(Lookup::Value("system")),
            || Some(42),
            7,
            |_| -> Result<Lookup<&str>, String> { panic!("app query") },
        );
        assert_eq!(element, Ok(Some("system")));
    }

    #[test]
    fn application_focus_fallback_fails_closed() {
        for condition in 0..7 {
            let calls = Cell::new(0);
            let frontmost = || {
                calls.set(calls.get() + 1);
                match (condition, calls.get()) {
                    (0, _) => None,
                    (1, _) => Some(7),  // our own process
                    (2, _) => Some(0),  // invalid pid
                    (3, 2) => Some(43), // foreground changed during query
                    _ => Some(42),
                }
            };
            let element = focused_element(
                || {
                    if condition == 4 {
                        Err("AX timeout".to_string())
                    } else {
                        Ok(Lookup::NoValue)
                    }
                },
                frontmost,
                7,
                |pid| match condition {
                    5 => Ok(Lookup::Unsupported), // no usable focus in either path
                    6 => Err(format!("AX permission denied ({pid})")),
                    _ => Ok(Lookup::Value("field")),
                },
            );
            assert!(element.is_err(), "condition {condition}");
        }
    }

    // The compatibility route may only see "no focus" when BOTH queries report
    // kAXErrorNoValue for one stable external foreground process.
    #[test]
    fn no_focus_is_reported_only_when_both_queries_have_no_value() {
        let both = focused_element(
            || Ok(Lookup::NoValue),
            || Some(42),
            7,
            |_| Ok(Lookup::<&str>::NoValue),
        );
        assert_eq!(both, Ok(None));
        for (system, app) in [
            (Lookup::<&str>::Unsupported, Lookup::<&str>::NoValue),
            (Lookup::NoValue, Lookup::Unsupported),
            (Lookup::Unsupported, Lookup::Unsupported),
        ] {
            let result = focused_element(|| Ok(system), || Some(42), 7, |_| Ok(app));
            assert!(result.is_err());
        }
        // Own process, no foreground, or a foreground change is never "no focus".
        for frontmost in [None, Some(7), Some(0)] {
            let result = focused_element(
                || Ok(Lookup::NoValue),
                || frontmost,
                7,
                |_| Ok(Lookup::<&str>::NoValue),
            );
            assert!(result.is_err(), "{frontmost:?}");
        }
        let calls = Cell::new(0);
        let changed = focused_element(
            || Ok(Lookup::NoValue),
            || {
                calls.set(calls.get() + 1);
                Some(if calls.get() == 1 { 42 } else { 43 })
            },
            7,
            |_| Ok(Lookup::<&str>::NoValue),
        );
        assert!(changed.is_err());
        let error = focused_element(
            || Ok(Lookup::NoValue),
            || Some(42),
            7,
            |_| Err::<Lookup<&str>, _>("AX timeout".to_string()),
        );
        assert!(error.is_err());
    }

    #[test]
    fn secure_native_field_is_not_a_fallback_candidate() {
        let backend = Fake::default();
        backend.native.set(Some(1));
        backend.secure.set(true);
        assert!(Destination::capture(&backend, OFF).is_err());
    }

    #[test]
    fn delivery_rechecks_foreground_and_both_secure_input_guards() {
        for condition in 0..7 {
            let backend = Fake::default();
            let (target, _) = Destination::capture(&backend, OFF).unwrap();
            match condition {
                0 => backend.frontmost.set(None),
                1 => backend.frontmost.set(Some(43)),
                2 => backend.frontmost.set(Some(7)),
                3 => backend.secure.set(true),
                4 => backend.secure_input.set(true),
                5 => backend.focus_error.set(true),
                _ => backend.focus_pid.set(43),
            }
            assert!(
                target.insert(&backend, "text").is_err(),
                "condition {condition}"
            );
            assert!(backend.typed.borrow().is_empty());
            assert!(backend.writes.borrow().is_empty());
        }
    }

    #[test]
    fn fallback_does_not_switch_to_a_new_native_target_at_delivery() {
        let backend = Fake::default();
        let (target, _) = Destination::capture(&backend, OFF).unwrap();
        backend.native.set(Some(1));
        target.insert(&backend, "a\nb").unwrap();
        assert_eq!(*backend.typed.borrow(), ["a b"]);
        assert!(backend.writes.borrow().is_empty());
    }

    #[test]
    fn line_breaks_and_controls_cannot_submit_terminal_commands() {
        for (input, expected) in [
            ("", ""),
            ("one\ntwo", "one two"),
            ("one\r\ntwo\rthree", "one two three"),
            ("one\n\ntwo", "one two"),
            ("\n\r\n", " "),
            ("a\u{85}b\u{2028}c\u{2029}d", "a b c d"),
            ("\t\u{1b}\u{0}x\u{7f}", " x "),
            ("  café  日本語 🦀  ", "  café  日本語 🦀  "),
        ] {
            assert_eq!(flatten_newlines(input), expected);
        }
    }

    #[test]
    fn unicode_events_preserve_surrogates_at_chunk_boundaries() {
        for text in ["", "a", "1234567890123456789🦀é日本語🦀🦀🦀🦀🦀🦀"] {
            let chunks: Vec<_> = unicode_chunks(text).collect();
            assert_eq!(chunks.concat(), text);
            assert!(chunks
                .iter()
                .all(|chunk| !chunk.is_empty() && chunk.encode_utf16().count() <= 20));
        }
    }

    #[test]
    fn failed_typing_retains_original_transcript_and_is_not_replayed() {
        let backend = Fake::default();
        let (target, _) = Destination::capture(&backend, OFF).unwrap();
        backend.write_error.set(true);
        let mut sessions = crate::session::Sessions::default();
        let id = sessions.begin();
        assert!(sessions
            .deliver(id, "a\nb".into(), |_, text| target.insert(&backend, text))
            .is_err());
        assert_eq!(sessions.recovery().as_deref(), Some("a\nb"));
        assert_eq!(
            sessions.take_history(id).map(|r| r.text).as_deref(),
            Some("a\nb")
        );
        assert!(sessions
            .deliver(id, "a\nb".into(), |_, _| panic!("must not retry"))
            .is_err());
        assert_eq!(*backend.typed.borrow(), ["a b"]);
        assert!(sessions.take_history(id).is_none());
    }

    #[test]
    fn cancelled_and_superseded_sessions_never_type() {
        let backend = Fake::default();
        let (target, _) = Destination::capture(&backend, OFF).unwrap();
        let mut sessions = crate::session::Sessions::default();
        let cancelled = sessions.begin();
        sessions.cancel();
        assert!(!sessions
            .deliver(cancelled, "text".into(), |_, text| target
                .insert(&backend, text))
            .unwrap());
        let stale = sessions.begin();
        sessions.begin();
        assert!(!sessions
            .deliver(stale, "text".into(), |_, text| target
                .insert(&backend, text))
            .unwrap());
        assert!(backend.typed.borrow().is_empty());
    }

    fn diagnose(backend: &Fake) -> (Result<Destination<u8>, String>, RouteDiagnostics) {
        let mut diag = RouteDiagnostics::default();
        let result = Destination::capture_with(backend, OFF, &mut diag).map(|(d, _)| d);
        (result, diag)
    }

    #[test]
    fn diagnostics_report_the_route_chosen_for_each_capture_case() {
        // Writable native text field -> AX write to the captured element.
        let backend = Fake::default();
        backend.native.set(Some(1));
        backend.role.set(AxRole::TextArea);
        let (target, diag) = diagnose(&backend);
        assert!(matches!(target, Ok(Destination::Accessibility(_))));
        assert_eq!(diag.route, Some("accessibility"));
        assert_eq!(diag.ax_role, Some(AxRole::TextArea));
        assert!(diag.native_target);
        assert_eq!(diag.writable, "true");
        assert!(!diag.secure && diag.error.is_none());

        // Readable selection without a setter -> guarded keystrokes.
        let backend = Fake::default();
        backend.native.set(Some(1));
        backend.writable.set(false);
        backend.role.set(AxRole::TextField);
        let (target, diag) = diagnose(&backend);
        assert!(matches!(target, Ok(Destination::GuardedKeystrokes(..))));
        assert_eq!(diag.route, Some("guarded_keystrokes"));
        assert_eq!(diag.writable, "false");
        assert!(diag.native_target);

        // No text-role element (e.g. a browser web area) -> process-only fallback.
        let backend = Fake::default();
        backend.role.set(AxRole::WebArea);
        let (target, diag) = diagnose(&backend);
        assert!(matches!(target, Ok(Destination::Keystrokes(42))));
        assert_eq!(diag.route, Some("process_keystrokes"));
        assert_eq!(diag.ax_role, Some(AxRole::WebArea));
        assert!(!diag.native_target);
        assert_eq!(diag.writable, "not_queried");
        let json = diag.to_json();
        assert_eq!(json["route"], "process_keystrokes");
        assert_eq!(json["ax_role"], "AXWebArea");
    }

    #[test]
    fn diagnostics_report_refusals_without_a_route() {
        let backend = Fake::default();
        backend.secure.set(true);
        backend.role.set(AxRole::SecureTextField);
        let (target, diag) = diagnose(&backend);
        assert!(target.is_err());
        assert_eq!(diag.route, None);
        assert!(diag.secure);
        assert_eq!(
            diag.error.as_deref(),
            Some("Focus an editable, non-password text field")
        );

        let backend = Fake::default();
        backend.secure_input.set(true);
        let (target, diag) = diagnose(&backend);
        assert!(target.is_err());
        assert_eq!(diag.route, None);
        assert!(diag.secure);

        let backend = Fake::default();
        backend.native.set(Some(1));
        backend.capability_error.set(true);
        let (target, diag) = diagnose(&backend);
        assert!(target.is_err());
        assert_eq!(diag.route, None);
        assert_eq!(diag.writable, "error");
        assert!(diag.error.is_some());
    }

    #[test]
    fn diagnostics_never_contain_the_transcript() {
        let transcript = "secret transcript phrase 4711";
        for native in [None, Some(1)] {
            let backend = Fake::default();
            backend.native.set(native);
            let (target, diag) = diagnose(&backend);
            target.unwrap().insert(&backend, transcript).unwrap();
            let formatted = diag.to_json().to_string();
            assert!(!formatted.contains("4711") && !formatted.contains("secret"));
        }
    }

    /// Stand-in for the setup practice sink: records deliveries, and can be
    /// made stale (step left / re-armed / window unfocused).
    #[derive(Default)]
    struct Practice {
        stale: std::sync::atomic::AtomicBool,
        delivered: std::sync::Mutex<Vec<String>>,
    }
    impl InternalSink for Practice {
        fn validate(&self) -> Result<(), String> {
            if self.stale.load(std::sync::atomic::Ordering::SeqCst) {
                Err("Setup practice step changed".into())
            } else {
                Ok(())
            }
        }
        fn deliver(&self, text: &str) -> Result<(), String> {
            self.delivered.lock().unwrap().push(text.to_string());
            Ok(())
        }
    }

    #[test]
    fn practice_destination_delivers_in_app_only_and_never_touches_ax_keys_or_clipboard() {
        let sink = std::sync::Arc::new(Practice::default());
        let target = Destination::<u8>::Internal(Internal(sink.clone()));
        assert_eq!(target.route(), "setup_practice");
        let backend = Fake::default();
        target.insert(&backend, "line one\nline two").unwrap();
        assert_eq!(*sink.delivered.lock().unwrap(), ["line one\nline two"]);
        assert!(backend.writes.borrow().is_empty() && backend.typed.borrow().is_empty());
        untouched(&backend);

        sink.stale.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(target.insert(&backend, "late").is_err());
        assert_eq!(sink.delivered.lock().unwrap().len(), 1);
    }

    #[test]
    fn practice_sessions_obey_cancel_and_stale_rules() {
        let sink = std::sync::Arc::new(Practice::default());
        let target = Destination::<u8>::Internal(Internal(sink.clone()));
        let backend = Fake::default();
        let mut sessions = crate::session::Sessions::default();
        let cancelled = sessions.begin();
        sessions.cancel();
        assert!(!sessions
            .deliver(cancelled, "a".into(), |_, text| target
                .insert(&backend, text))
            .unwrap());
        let stale = sessions.begin();
        sessions.begin();
        assert!(!sessions
            .deliver(stale, "b".into(), |_, text| target.insert(&backend, text))
            .unwrap());
        assert!(sink.delivered.lock().unwrap().is_empty());
        let current = sessions.begin();
        assert!(sessions
            .deliver(current, "c".into(), |_, text| target.insert(&backend, text))
            .unwrap());
        assert_eq!(*sink.delivered.lock().unwrap(), ["c"]);
    }

    #[test]
    fn diagnostics_report_the_compatibility_paste_route_without_content() {
        let backend = Fake::default();
        backend.focus_absent.set(true);
        let mut diag = RouteDiagnostics::default();
        let (target, _) = Destination::capture_with(&backend, on(&backend), &mut diag).unwrap();
        assert!(matches!(target, Destination::Paste { pid: 42, .. }));
        assert_eq!(diag.route, Some("compatibility_paste"));
        assert_eq!(diag.ax_role, None);
        assert!(!diag.native_target && !diag.secure);
        assert_eq!(diag.writable, "not_queried");
        target
            .insert(&backend, "secret transcript phrase 4711")
            .unwrap();
        let formatted = diag.to_json().to_string();
        assert!(!formatted.contains("4711") && !formatted.contains("secret"));
        assert!(
            !formatted.contains("teams2"),
            "no bundle identifiers either"
        );

        // With paste off, the same state is a refusal with no route.
        let backend = Fake::default();
        backend.focus_absent.set(true);
        let mut diag = RouteDiagnostics::default();
        assert!(Destination::capture_with(&backend, OFF, &mut diag).is_err());
        assert_eq!(diag.route, None);
        assert!(diag.error.is_some());
    }

    fn paste_target(backend: &Fake) -> Destination<u8> {
        let (target, pid) = Destination::capture(backend, on(backend)).unwrap();
        assert_eq!(pid, 42);
        assert!(matches!(target, Destination::Paste { pid: 42, .. }));
        target
    }

    fn untouched(backend: &Fake) {
        assert_eq!(backend.clip.borrow().change, 1);
        assert_eq!(backend.clip.borrow().contents, "user copy");
        assert!(backend.clip.borrow().offer.is_none());
        assert!(backend.posted.borrow().is_empty());
        assert!(backend.pending.borrow().is_none());
    }

    #[test]
    fn missing_or_failed_focus_allows_any_bound_app_only_when_enabled() {
        for case in 0..5 {
            let backend = Fake::paste_ready();
            let compatibility = match case {
                0 => OFF,
                1 | 2 => {
                    // Native and web clients both use paste.
                    let bundle = ["com.apple.TextEdit", "com.microsoft.teams"][case - 1];
                    backend.identity.borrow_mut().as_mut().unwrap().bundle = bundle.into();
                    on(&backend)
                }
                3 => {
                    // No app record: the foreground pid alone binds paste.
                    *backend.identity.borrow_mut() = None;
                    on(&backend)
                }
                _ => {
                    // An AX error need not prevent paste.
                    backend.focus_error.set(true);
                    on(&backend)
                }
            };
            let captured = Destination::capture(&backend, compatibility);
            if case == 0 {
                assert!(captured.is_err(), "case {case}");
            } else {
                let (target, pid) = captured.unwrap();
                assert_eq!(pid, 42);
                assert!(matches!(target, Destination::Paste { .. }));
                target.insert(&backend, "one").unwrap();
                assert_eq!(*backend.posted.borrow(), [(42, 9)]);
                assert!(backend.typed.borrow().is_empty() && backend.writes.borrow().is_empty());
                continue;
            }
            untouched(&backend);
        }
        let backend = Fake::paste_ready();
        assert_eq!(
            backend.identity.borrow().as_ref().unwrap().bundle,
            "com.microsoft.teams2"
        );
        paste_target(&backend);
    }

    #[test]
    fn paste_capture_requires_external_foreground_without_secure_input() {
        for case in 0..3 {
            let backend = Fake::paste_ready();
            let compatibility = on(&backend);
            match case {
                0 => backend.frontmost.set(None),
                1 => backend.frontmost.set(Some(7)),
                _ => backend.secure_input.set(true),
            }
            assert!(
                Destination::capture(&backend, compatibility).is_err(),
                "case {case}"
            );
        }
    }

    #[test]
    fn paste_capture_requires_the_key_down_app_instance() {
        let other_app = Foreground {
            pid: 41,
            app: Some(AppIdentity {
                bundle: "com.apple.Notes".into(),
                launched: 1,
            }),
        };
        let relaunched = Foreground {
            pid: 42,
            app: Some(AppIdentity {
                launched: 2,
                ..teams()
            }),
        };
        for key_down in [None, Some(other_app), Some(relaunched)] {
            let backend = Fake::paste_ready();
            let compatibility = Compatibility {
                clipboard_paste: true,
                key_down,
            };
            assert!(Destination::capture(&backend, compatibility).is_err());
            untouched(&backend);
        }
    }

    #[test]
    fn paste_on_delivers_to_a_writable_field_owned_by_another_process() {
        let backend = Fake::default();
        backend.native.set(Some(1));
        backend.frontmost.set(Some(100));
        let (target, pid) = Destination::capture(&backend, on(&backend)).unwrap();
        assert_eq!(pid, 42);
        assert!(matches!(target, Destination::Accessibility(1)));
        target.insert(&backend, "once").unwrap();
        assert_eq!(*backend.writes.borrow(), ["once"]);
        assert!(backend.typed.borrow().is_empty());
        untouched(&backend);

        // Without a writable caret, or for a password field, nothing is sent.
        for secure in [false, true] {
            backend.writable.set(secure);
            backend.secure.set(secure);
            assert!(Destination::capture(&backend, on(&backend)).is_err());
        }
        untouched(&backend);
    }

    #[test]
    fn an_app_without_identity_pastes_only_while_its_pid_stays_foreground() {
        let backend = Fake::default();
        backend.native.set(Some(1));
        *backend.identity.borrow_mut() = None;
        let target = paste_target(&backend);
        backend.frontmost.set(Some(43));
        assert!(target.insert(&backend, "text").is_err());
        untouched(&backend);
        backend.frontmost.set(Some(42));
        target.insert(&backend, "once").unwrap();
        assert_eq!(*backend.posted.borrow(), [(42, 9)]);
        assert!(backend.writes.borrow().is_empty() && backend.typed.borrow().is_empty());
    }

    #[test]
    fn only_enabled_paste_reads_key_down_and_enables_the_route() {
        let backend = Fake::paste_ready();
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            foreground_of(&backend)
        };
        let disabled = Compatibility::decide(false, read);
        assert!(!disabled.clipboard_paste && disabled.key_down.is_none());
        assert_eq!(reads.get(), 0);

        // With paste off, the no-focus state is refused as before.
        assert!(Destination::capture(&backend, disabled).is_err());
        untouched(&backend);

        // Every build (release included) honours the setting.
        let enabled = Compatibility::decide(true, read);
        assert_eq!(reads.get(), 1);
        assert_eq!(
            enabled.key_down,
            Some(Foreground {
                pid: 42,
                app: Some(teams())
            })
        );
        let (target, pid) = Destination::capture(&backend, enabled).unwrap();
        assert_eq!(pid, 42);
        assert!(matches!(target, Destination::Paste { pid: 42, .. }));
    }

    #[test]
    fn an_offer_that_expires_before_the_chord_is_not_posted() {
        let backend = Fake::paste_ready();
        let target = paste_target(&backend);
        backend
            .after_write
            .set(Some(|b| b.advance(Duration::from_millis(1600))));
        assert!(target.insert(&backend, "text").is_err());
        assert!(backend.posted.borrow().is_empty());
        assert!(backend.pending.borrow().is_none());
        assert_eq!(backend.clip.borrow().contents, "user copy");
    }

    #[test]
    fn focused_routes_use_paste_by_default_and_original_routes_when_off() {
        let backend = Fake::default();
        paste_target(&backend);
        assert!(matches!(
            Destination::capture(&backend, OFF).unwrap().0,
            Destination::Keystrokes(42)
        ));
        backend.native.set(Some(1));
        paste_target(&backend);
        assert!(matches!(
            Destination::capture(&backend, OFF).unwrap().0,
            Destination::Accessibility(1)
        ));
        backend.secure.set(true);
        assert!(Destination::capture(&backend, on(&backend)).is_err());
        assert!(backend.posted.borrow().is_empty());
    }

    #[test]
    fn focused_paste_never_attempts_a_native_write_even_on_ax_failure() {
        for case in 0..5 {
            let backend = Fake::default();
            backend.native.set(Some(1));
            backend.capability_error.set(case == 1);
            let target = paste_target(&backend);
            match case {
                2 => backend.focus_error.set(true),
                3 => backend
                    .after_snapshot
                    .set(Some(|b| b.focus_error.set(true))),
                4 => backend.after_write.set(Some(|b| b.focus_error.set(true))),
                _ => {}
            }
            target.insert(&backend, "once").unwrap();
            assert_eq!(*backend.posted.borrow(), [(42, 9)]);
            assert!(backend.writes.borrow().is_empty() && backend.typed.borrow().is_empty());
        }
    }

    #[test]
    fn unsafe_snapshot_uses_only_an_original_still_valid_fallback() {
        for case in 0..7 {
            let backend = Fake::default();
            backend.clip.borrow_mut().restorable = false;
            backend.native.set((case != 0).then_some(1));
            backend.writable.set(case != 1);
            backend.capability_error.set(case == 6);
            let target = paste_target(&backend);
            match case {
                3 => backend.stale.set(true),
                4 => backend.frontmost.set(Some(43)),
                5 => backend.secure_input.set(true),
                _ => {}
            }
            let mut route = None;
            let result = target.insert_routed(
                &backend, "one
two", &mut route,
            );
            untouched(&backend);
            assert_eq!(result.is_ok(), case < 3);
            if case < 2 {
                assert_eq!(*backend.typed.borrow(), ["one two"]);
                assert_eq!(
                    route,
                    Some(if case == 0 {
                        "process_keystrokes"
                    } else {
                        "guarded_keystrokes"
                    })
                );
            } else {
                assert!(backend.typed.borrow().is_empty());
            }
            if case == 2 {
                assert_eq!(*backend.writes.borrow(), ["one two"]);
                assert_eq!(route, Some("accessibility"));
            } else {
                assert!(backend.writes.borrow().is_empty());
            }
        }
    }

    #[test]
    fn shortcut_release_before_delivery_allows_one_chord() {
        let backend = Fake::default();
        let target = paste_target(&backend);
        backend.held.set(true);
        crate::clipboard::wait_for_release(
            || backend.input_held(),
            |delay| {
                backend.advance(delay);
                if backend.elapsed.get() >= Duration::from_millis(80) {
                    backend.held.set(false);
                }
            },
        );
        assert_eq!(backend.elapsed.get(), Duration::from_millis(80));
        target.insert(&backend, "once").unwrap();
        assert_eq!(*backend.posted.borrow(), [(42, 9)]);
    }

    #[test]
    fn an_unrequested_chord_remains_recoverable_without_replay() {
        let backend = Fake::default();
        let target = paste_target(&backend);
        let mut sessions = crate::session::Sessions::default();
        let id = sessions.begin();
        assert!(sessions
            .deliver(id, "one".into(), |_, text| target.insert(&backend, text))
            .unwrap());
        assert_eq!(backend.run_cleanup(), Some(None));
        assert_eq!(backend.misses.get(), 1);
        assert_eq!(sessions.recovery().as_deref(), Some("one"));
        assert!(!sessions.deliver(id, "two".into(), |_, _| panic!()).unwrap());
        assert_eq!(backend.posted.borrow().len(), 1);
    }

    #[test]
    fn requested_paste_restores_only_after_the_grace_step() {
        let backend = Fake::paste_ready();
        let target = paste_target(&backend);
        target
            .insert(&backend, "Hi team\r\n\nsecond\tline\u{1b}\n")
            .unwrap();
        assert_eq!(*backend.posted.borrow(), [(42, 9)]);
        let transcript = Some("Hi team second line ".to_string());
        assert_eq!(backend.read(), transcript);
        // Every reader still sees the supplied transcript during grace.
        assert_eq!(backend.run_cleanup(), Some(None));
        assert_eq!(backend.read(), transcript);
        assert_eq!(backend.run_cleanup(), Some(Some(Restore::Restored)));
        assert_eq!(backend.read().as_deref(), Some("user copy"));
        assert!(backend.typed.borrow().is_empty() && backend.writes.borrow().is_empty());
        assert!(backend.run_cleanup().is_none());
    }

    #[test]
    fn unrequested_paste_is_withdrawn_then_restored_after_a_long_delay() {
        let backend = Fake::paste_ready();
        paste_target(&backend).insert(&backend, "text").unwrap();
        assert_eq!(backend.run_cleanup(), Some(None));
        assert_eq!(backend.elapsed.get(), Duration::from_millis(1500));
        assert_eq!(backend.misses.get(), 1);
        // A late read gets neither the transcript nor the previous clipboard.
        assert_eq!(backend.read(), None);
        assert_eq!(backend.run_cleanup(), Some(Some(Restore::Restored)));
        assert_eq!(backend.elapsed.get(), Duration::from_millis(3500));
        assert_eq!(backend.read().as_deref(), Some("user copy"));
        assert_eq!(backend.posted.borrow().len(), 1);
        assert!(backend.run_cleanup().is_none());
    }

    #[test]
    fn a_request_after_the_deadline_cannot_shorten_the_withdrawal_delay() {
        let backend = Fake::paste_ready();
        paste_target(&backend).insert(&backend, "text").unwrap();
        // The main run loop is busy: the read arrives after the deadline but
        // before the cleanup timer runs.
        backend.advance(Duration::from_millis(1600));
        assert_eq!(backend.read(), None);
        let (lease, saved, stage) = backend.take_cleanup().unwrap();
        assert_eq!(cleanup(&backend, lease, saved, stage), None);
        assert_eq!(backend.read(), None);
        assert_eq!(backend.misses.get(), 1);
        assert_eq!(backend.run_cleanup(), Some(Some(Restore::Restored)));
        assert_eq!(backend.elapsed.get(), Duration::from_millis(3600));
        assert_eq!(backend.read().as_deref(), Some("user copy"));
    }

    #[test]
    fn early_request_restores_relative_to_request_instead_of_deadline() {
        let backend = Fake::paste_ready();
        let target = paste_target(&backend);
        // Slow checks between the write and the chord.
        backend
            .after_write
            .set(Some(|b| b.advance(Duration::from_millis(800))));
        target.insert(&backend, "text").unwrap();
        assert_eq!(backend.read().as_deref(), Some("text"));
        assert_eq!(backend.run_cleanup(), Some(None));
        assert_eq!(backend.elapsed.get(), Duration::from_millis(800));
        assert_eq!(backend.run_cleanup(), Some(Some(Restore::Restored)));
        assert_eq!(backend.elapsed.get(), Duration::from_millis(1300));
        assert_eq!(backend.misses.get(), 0);
    }

    #[test]
    fn intervening_copy_is_never_overwritten() {
        for requested in [false, true] {
            let backend = Fake::paste_ready();
            paste_target(&backend).insert(&backend, "text").unwrap();
            if requested {
                backend.read();
                assert_eq!(backend.run_cleanup(), Some(None));
            }
            backend.user_copies("newer copy");
            if !requested {
                assert_eq!(backend.run_cleanup(), Some(None));
                assert_eq!(backend.misses.get(), 1);
            }
            assert_eq!(backend.run_cleanup(), Some(Some(Restore::LeftUserCopy)));
            assert_eq!(backend.read().as_deref(), Some("newer copy"));
        }
    }

    #[test]
    fn delivery_refusals_happen_before_any_clipboard_change() {
        for case in 0..14 {
            let backend = Fake::paste_ready();
            let target = paste_target(&backend);
            match case {
                0 => backend.frontmost.set(Some(43)),
                1 => backend.frontmost.set(None),
                2 => backend.frontmost.set(Some(7)),
                // Relaunched app reusing the pid.
                3 => backend.identity.borrow_mut().as_mut().unwrap().launched = 2,
                // Instance evidence no longer available.
                4 => *backend.identity.borrow_mut() = None,
                5 => backend.secure_input.set(true),
                6 => {
                    backend.focus_absent.set(false);
                    backend.secure.set(true);
                }
                7 => {
                    backend.focus_absent.set(false);
                    backend.focus_pid.set(43);
                }
                8 => {
                    backend.focus_error.set(true);
                    backend.secure_input.set(true);
                }
                9 => backend.held.set(true),
                10 => backend.key.set(None),
                11 => backend.key.set(Some(0x24)),
                12 => backend.key.set(Some(0x4c)),
                _ => backend.clip.borrow_mut().restorable = false,
            }
            assert!(target.insert(&backend, "text").is_err(), "case {case}");
            untouched(&backend);
        }
    }

    #[test]
    fn changes_during_the_snapshot_refuse_before_publishing() {
        let cases: [fn(&Fake); 7] = [
            |b| b.frontmost.set(Some(43)),
            |b| b.held.set(true),
            |b| b.secure_input.set(true),
            |b| {
                b.focus_absent.set(false);
                b.secure.set(true);
            },
            |b| b.identity.borrow_mut().as_mut().unwrap().launched = 2,
            |b| b.key.set(Some(11)),
            |b| b.user_copies("newer copy"),
        ];
        for (index, change) in cases.into_iter().enumerate() {
            let backend = Fake::paste_ready();
            let target = paste_target(&backend);
            backend.after_snapshot.set(Some(change));
            assert!(target.insert(&backend, "text").is_err(), "case {index}");
            let clip = backend.clip.borrow();
            assert!(clip.offer.is_none(), "case {index}");
            assert!(backend.posted.borrow().is_empty());
            if index == 6 {
                // The newer copy is never cleared.
                assert_eq!((clip.change, clip.contents.as_str()), (2, "newer copy"));
            } else {
                drop(clip);
                untouched(&backend);
            }
        }
    }

    #[test]
    fn changes_while_preparing_the_clipboard_abort_and_restore() {
        let cases: [fn(&Fake); 7] = [
            |b| b.frontmost.set(Some(43)),
            |b| b.held.set(true),
            |b| b.secure_input.set(true),
            |b| {
                b.focus_absent.set(false);
                b.secure.set(true);
            },
            |b| b.identity.borrow_mut().as_mut().unwrap().launched = 2,
            // Keyboard layout changed: the resolved Command-V key moved.
            |b| b.key.set(Some(11)),
            |b| b.user_copies("newer copy"),
        ];
        for (index, change) in cases.into_iter().enumerate() {
            let backend = Fake::paste_ready();
            let target = paste_target(&backend);
            backend.after_write.set(Some(change));
            assert!(target.insert(&backend, "text").is_err(), "case {index}");
            assert!(backend.posted.borrow().is_empty());
            assert!(backend.pending.borrow().is_none());

            let expected = if index == 6 {
                "newer copy"
            } else {
                "user copy"
            };
            assert_eq!(backend.read().as_deref(), Some(expected), "case {index}");
        }
    }

    #[test]
    fn write_or_event_failure_restores_without_posting() {
        for post in [false, true] {
            let backend = Fake::paste_ready();
            let target = paste_target(&backend);
            backend.write_fails.set(!post);
            backend.post_fails.set(post);
            assert!(target.insert(&backend, "text").is_err());
            assert!(backend.posted.borrow().is_empty());
            assert!(backend.pending.borrow().is_none());
            assert_eq!(backend.clip.borrow().contents, "user copy");
        }
        // An item that cannot be prepared never clears the clipboard.
        let backend = Fake::paste_ready();
        let target = paste_target(&backend);
        backend.write_prep_fails.set(true);
        assert!(target.insert(&backend, "text").is_err());
        untouched(&backend);
    }

    #[test]
    fn a_paste_is_refused_while_the_previous_one_settles() {
        let backend = Fake::paste_ready();
        paste_target(&backend).insert(&backend, "first").unwrap();
        let change = backend.clip.borrow().change;
        assert!(paste_target(&backend).insert(&backend, "second").is_err());
        assert_eq!(backend.posted.borrow().len(), 1);
        assert_eq!(backend.clip.borrow().change, change);
        backend.read();
        assert_eq!(backend.run_cleanup(), Some(None));
        assert!(paste_target(&backend).insert(&backend, "second").is_err());
        assert_eq!(backend.run_cleanup(), Some(Some(Restore::Restored)));
        paste_target(&backend).insert(&backend, "second").unwrap();
        assert_eq!(backend.posted.borrow().len(), 2);
        assert_eq!(backend.read().as_deref(), Some("second"));
    }

    #[test]
    fn exit_settles_a_pending_paste_with_the_same_ownership_rules() {
        for (requested, copied, expected, contents) in [
            (true, false, Restore::Restored, Some("user copy")),
            (true, true, Restore::LeftUserCopy, Some("newer copy")),
            (false, false, Restore::Restored, Some("user copy")),
            (false, true, Restore::LeftUserCopy, Some("newer copy")),
        ] {
            let backend = Fake::paste_ready();
            paste_target(&backend).insert(&backend, "text").unwrap();
            if requested {
                backend.read();
            }
            if copied {
                backend.user_copies("newer copy");
            }
            assert_eq!(settle_pending(&backend), Some(expected));
            assert_eq!(backend.read().as_deref(), contents);
            assert!(backend.pending.borrow().is_none());
            assert_eq!(settle_pending(&backend), None);
        }
    }

    #[test]
    fn paste_route_never_switches_to_a_native_target_at_delivery() {
        let backend = Fake::paste_ready();
        let target = paste_target(&backend);
        backend.focus_absent.set(false);
        backend.native.set(Some(1));
        target.insert(&backend, "a\nb").unwrap();
        assert_eq!(backend.posted.borrow().len(), 1);
        assert!(backend.writes.borrow().is_empty() && backend.typed.borrow().is_empty());
    }

    #[test]
    fn paste_is_attempted_once_and_cancelled_or_stale_sessions_never_paste() {
        let backend = Fake::paste_ready();
        let target = paste_target(&backend);
        let mut sessions = crate::session::Sessions::default();
        let cancelled = sessions.begin();
        sessions.cancel();
        assert!(!sessions
            .deliver(cancelled, "x".into(), |_, text| target
                .insert(&backend, text))
            .unwrap());
        let stale = sessions.begin();
        sessions.begin();
        assert!(!sessions
            .deliver(stale, "x".into(), |_, text| target.insert(&backend, text))
            .unwrap());
        untouched(&backend);

        backend.post_fails.set(true);
        let id = sessions.begin();
        assert!(sessions
            .deliver(id, "a\nb".into(), |_, text| target.insert(&backend, text))
            .is_err());
        assert_eq!(sessions.recovery().as_deref(), Some("a\nb"));
        backend.post_fails.set(false);
        assert!(sessions
            .deliver(id, "a\nb".into(), |_, _| panic!("must not retry"))
            .is_err());
        assert!(backend.posted.borrow().is_empty());
    }
}
