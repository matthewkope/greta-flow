//! Experimental compatibility paste: macOS pasteboard, key-state, and timer
//! primitives. The route logic and its tests live in `inject.rs`; this module
//! only touches AppKit and is used on the main thread.
//!
//! The transcript is offered lazily through a Greta-owned data provider, kept
//! local to this Mac, and tagged with the nspasteboard.org transient/concealed
//! markers. The previous clipboard is restored only from a bounded snapshot of
//! supported text formats, and only while Greta's write still owns the
//! pasteboard. Nothing here logs or persists clipboard or transcript contents.
use core_foundation::base::TCFType;
use core_foundation::data::{CFData, CFDataRef};
use core_foundation::date::CFAbsoluteTimeGetCurrent;
use core_foundation::runloop::{
    kCFRunLoopCommonModes, CFRunLoop, CFRunLoopTimer, CFRunLoopTimerContext, CFRunLoopTimerRef,
};
use core_foundation::string::CFStringRef;
use core_graphics::event::{CGEvent, CGEventFlags};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AllocAnyThread, DefinedClass};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardContentsOptions, NSPasteboardItem, NSPasteboardItemDataProvider,
    NSPasteboardType, NSPasteboardWriting, NSRunningApplication,
};
use objc2_foundation::{NSArray, NSData, NSString};
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

const PLAIN_TEXT: &str = "public.utf8-plain-text";
/// Text formats (and small text metadata browsers attach to copied text) that
/// are copied back after a paste. Any other format, including files, images,
/// promised data, and concealed/transient content, makes the clipboard
/// unrestorable, so the paste is refused before the clipboard is touched.
const RESTORABLE: &[&str] = &[
    PLAIN_TEXT,
    "public.utf16-plain-text",
    "public.utf16-external-plain-text",
    "public.rtf",
    "public.html",
    "public.url",
    "org.chromium.source-url",
];
/// nspasteboard.org conventions read by clipboard managers.
const TRANSIENT: &str = "org.nspasteboard.TransientType";
const CONCEALED: &str = "org.nspasteboard.ConcealedType";
/// Identifies Greta's own write if it is ever seen in a snapshot.
const MARKER: &str = "com.matthewkope.gretchenflow.compat-paste";
const MAX_ITEMS: usize = 4;
const MAX_BYTES: usize = 1 << 20;
/// How long the transcript may remain offered before the clipboard is
/// restored. A paste read after this point receives the restored clipboard.
pub(crate) const RESTORE_DELAY_SECONDS: f64 = 1.5;

/// Previous clipboard contents, held in memory only until restoration.
pub(crate) struct Saved(Vec<Vec<(String, Vec<u8>)>>);

pub(crate) struct Lease {
    change_count: isize,
    provider: Retained<Provider>,
}

pub(crate) fn snapshot() -> Result<Saved, String> {
    let refuse =
        || "Clipboard holds content that cannot be restored; use recovery text".to_string();
    let pasteboard = NSPasteboard::generalPasteboard();
    let items = pasteboard.pasteboardItems().unwrap_or_default();
    if items.len() > MAX_ITEMS {
        return Err(refuse());
    }
    let mut saved = Vec::with_capacity(items.len());
    let mut bytes = 0;
    for item in items.iter() {
        let mut formats = Vec::new();
        for kind in item.types().iter() {
            let kind = kind.to_string();
            // Concealed/transient content (for example a copied password) is
            // refused: restoring it would reset its owner's expiry tracking.
            if !RESTORABLE.contains(&kind.as_str()) {
                return Err(refuse());
            }
            let data = item
                .dataForType(&NSString::from_str(&kind))
                .ok_or_else(refuse)?
                .to_vec();
            bytes += data.len();
            if bytes > MAX_BYTES {
                return Err(refuse());
            }
            formats.push((kind, data));
        }
        saved.push(formats);
    }
    Ok(Saved(saved))
}

/// Offer `text` lazily as plain text. `Err` still returns a lease when the
/// pasteboard was cleared but the write failed, so the caller can restore.
pub(crate) fn write(text: &str) -> Result<Lease, Lease> {
    let provider = Provider::new(text);
    let item = NSPasteboardItem::new();
    let plain = NSString::from_str(PLAIN_TEXT);
    let offered = item.setDataProvider_forTypes(
        ProtocolObject::from_ref(&*provider),
        &NSArray::from_slice(&[&*plain]),
    );
    let empty = NSData::new();
    let marked = [TRANSIENT, CONCEALED, MARKER]
        .iter()
        .all(|kind| item.setData_forType(&empty, &NSString::from_str(kind)));
    let pasteboard = NSPasteboard::generalPasteboard();
    // Keep the transcript out of Universal Clipboard/Handoff.
    pasteboard.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    let written = offered
        && marked
        && pasteboard.writeObjects(&NSArray::from_retained_slice(&[ProtocolObject::<
            dyn NSPasteboardWriting,
        >::from_retained(
            item
        )]));
    let lease = Lease {
        change_count: pasteboard.changeCount(),
        provider,
    };
    if written {
        Ok(lease)
    } else {
        Err(lease)
    }
}

/// Stop offering the transcript. Returns whether any process requested it;
/// that may have been a clipboard utility, so it is diagnostic only.
pub(crate) fn invalidate(lease: &Lease) -> bool {
    let ivars = lease.provider.ivars();
    ivars.text.lock().map(|mut text| text.take()).ok();
    ivars.requested.load(Ordering::SeqCst)
}

pub(crate) fn owns(lease: &Lease) -> bool {
    NSPasteboard::generalPasteboard().changeCount() == lease.change_count
}

pub(crate) fn restore(saved: Saved) -> Result<(), String> {
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    if saved.0.is_empty() {
        return Ok(());
    }
    let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = saved
        .0
        .into_iter()
        .map(|formats| {
            let item = NSPasteboardItem::new();
            for (kind, data) in formats {
                item.setData_forType(&NSData::from_vec(data), &NSString::from_str(&kind));
            }
            ProtocolObject::from_retained(item)
        })
        .collect();
    if pasteboard.writeObjects(&NSArray::from_retained_slice(&items)) {
        Ok(())
    } else {
        Err("Clipboard restore failed".into())
    }
}

struct ProviderIvars {
    text: Mutex<Option<String>>,
    requested: AtomicBool,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and Provider has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "GretaFlowCompatPasteProvider"]
    #[ivars = ProviderIvars]
    struct Provider;

    unsafe impl NSObjectProtocol for Provider {}

    unsafe impl NSPasteboardItemDataProvider for Provider {
        #[unsafe(method(pasteboard:item:provideDataForType:))]
        fn provide(
            &self,
            _pasteboard: Option<&NSPasteboard>,
            item: &NSPasteboardItem,
            kind: &NSPasteboardType,
        ) {
            if kind.to_string() != PLAIN_TEXT {
                return;
            }
            self.ivars().requested.store(true, Ordering::SeqCst);
            // Supply once; an invalidated provider supplies nothing.
            let text = self.ivars().text.lock().ok().and_then(|mut t| t.take());
            if let Some(text) = text {
                item.setString_forType(&NSString::from_str(&text), kind);
            }
        }

        #[unsafe(method(pasteboardFinishedWithDataProvider:))]
        fn finished(&self, _pasteboard: &NSPasteboard) {
            self.ivars().text.lock().map(|mut text| text.take()).ok();
        }
    }
);

impl Provider {
    fn new(text: &str) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ProviderIvars {
            text: Mutex::new(Some(text.to_owned())),
            requested: AtomicBool::new(false),
        });
        unsafe { msg_send![super(this), init] }
    }
}

/// Bundle identifier and launch time distinguish a relaunched app that reuses a pid.
pub(crate) fn app_identity(pid: i32) -> Option<(String, Option<u64>)> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .filter(|app| !app.isTerminated())?;
    let bundle = app.bundleIdentifier()?.to_string();
    let launched = app
        .launchDate()
        .map(|date| date.timeIntervalSinceReferenceDate().to_bits());
    Some((bundle, launched))
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
}
const HID_STATE: i32 = 1; // kCGEventSourceStateHIDSystemState

/// Any held shift/control/option/command/fn modifier or key would alter a
/// synthesized Cmd+V. Caps Lock state is a lock, not a held key, and is ignored.
pub(crate) fn input_held() -> bool {
    const MODIFIERS: u64 = (1 << 17) | (1 << 18) | (1 << 19) | (1 << 20) | (1 << 23);
    unsafe {
        CGEventSourceFlagsState(HID_STATE) & MODIFIERS != 0
            || (0..0x80).any(|key| key != 0x39 && CGEventSourceKeyState(HID_STATE, key))
    }
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn TISCopyCurrentKeyboardLayoutInputSource() -> *const c_void;
    fn TISGetInputSourceProperty(source: *const c_void, key: CFStringRef) -> *const c_void;
    static kTISPropertyUnicodeKeyLayoutData: CFStringRef;
    fn LMGetKbdType() -> u8;
}
#[link(name = "CoreServices", kind = "framework")]
extern "C" {
    #[allow(clippy::too_many_arguments)]
    fn UCKeyTranslate(
        layout: *const c_void,
        key: u16,
        action: u16,
        modifiers: u32,
        keyboard: u32,
        options: u32,
        dead_key_state: *mut u32,
        max_length: usize,
        length: *mut usize,
        chars: *mut u16,
    ) -> i32;
}

/// The key that produces "v" with Command held in the current keyboard layout,
/// so non-QWERTY layouts do not turn the chord into another shortcut. `None`
/// when the layout cannot be read or has no such key; the caller refuses.
pub(crate) fn paste_key() -> Option<u16> {
    const DISPLAY: u16 = 3; // kUCKeyActionDisplay
    const COMMAND: u32 = 1; // (cmdKey >> 8) & 0xFF
    const NO_DEAD_KEYS: u32 = 1; // kUCKeyTranslateNoDeadKeysMask
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let layout = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData);
        let found = if layout.is_null() {
            None
        } else {
            let data = CFData::wrap_under_get_rule(layout as CFDataRef);
            let bytes = data.bytes().as_ptr() as *const c_void;
            let keyboard = u32::from(LMGetKbdType());
            (0..0x80u16).find(|&key| {
                let mut dead = 0;
                let mut length = 0;
                let mut chars = [0u16; 4];
                UCKeyTranslate(
                    bytes,
                    key,
                    DISPLAY,
                    COMMAND,
                    keyboard,
                    NO_DEAD_KEYS,
                    &mut dead,
                    chars.len(),
                    &mut length,
                    chars.as_mut_ptr(),
                ) == 0
                    && length == 1
                    && (chars[0] == u16::from(b'v') || chars[0] == u16::from(b'V'))
            })
        };
        core_foundation::base::CFRelease(source);
        found
    }
}

/// Post exactly one Command+key down/up pair to `pid`. Both events are created
/// before either is posted, so an error means nothing was sent.
pub(crate) fn post_paste(pid: i32, key: u16) -> Result<(), String> {
    let error = || "Cannot create paste event; transcript retained for recovery".to_string();
    let source = CGEventSource::new(CGEventSourceStateID::Private).map_err(|_| error())?;
    let down = CGEvent::new_keyboard_event(source.clone(), key, true).map_err(|_| error())?;
    let up = CGEvent::new_keyboard_event(source, key, false).map_err(|_| error())?;
    for event in [&down, &up] {
        event.set_flags(CGEventFlags::CGEventFlagCommand);
    }
    down.post_to_pid(pid);
    up.post_to_pid(pid);
    Ok(())
}

type Finish = fn(Lease, Saved);

thread_local! {
    /// At most one pending restoration, owned by the main thread.
    static PENDING: RefCell<Option<(usize, Lease, Saved, Finish)>> = const { RefCell::new(None) };
}

/// Run `finish` from a one-shot main run-loop timer after the restore delay,
/// unless `take_deferred` claims it first. Nothing blocks or spins the run loop.
pub(crate) fn defer(lease: Lease, saved: Saved, finish: Finish) {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let previous = PENDING.with(|p| p.borrow_mut().replace((id, lease, saved, finish)));
    if let Some((_, lease, saved, finish)) = previous {
        finish(lease, saved);
    }
    extern "C" fn fire(_: CFRunLoopTimerRef, info: *mut c_void) {
        let id = info as usize;
        let pending = PENDING.with(|p| {
            let mut p = p.borrow_mut();
            if p.as_ref().is_some_and(|(pending, ..)| *pending == id) {
                p.take()
            } else {
                None
            }
        });
        if let Some((_, lease, saved, finish)) = pending {
            finish(lease, saved);
        }
    }
    let mut context = CFRunLoopTimerContext {
        version: 0,
        info: id as *mut c_void,
        retain: None,
        release: None,
        copyDescription: None,
    };
    let timer = CFRunLoopTimer::new(
        unsafe { CFAbsoluteTimeGetCurrent() } + RESTORE_DELAY_SECONDS,
        0.,
        0,
        0,
        fire,
        &mut context,
    );
    CFRunLoop::get_main().add_timer(&timer, unsafe { kCFRunLoopCommonModes });
}

pub(crate) fn take_deferred() -> Option<(Lease, Saved)> {
    PENDING.with(|p| {
        p.borrow_mut()
            .take()
            .map(|(_, lease, saved, _)| (lease, saved))
    })
}
