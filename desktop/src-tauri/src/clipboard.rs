//! Paste everywhere: macOS pasteboard, key-state, and timer
//! primitives. The route logic and its tests live in `inject.rs`; this module
//! only touches AppKit and is used on the main thread.
//!
//! The transcript is offered lazily through a Greta-owned data provider, kept
//! local to this Mac, and tagged with the nspasteboard.org transient/concealed
//! markers. The snapshot and the transcript lease are each bound to the
//! pasteboard change count of their generation; every destructive clear or
//! restore first checks that generation. AppKit has no conditional replace, so
//! a copy landing between that check and the clear is a residual race. Nothing
//! here logs or persists clipboard or transcript contents.
use crate::inject::{Restore, Stage};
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
use std::sync::Mutex;
use std::time::{Duration, Instant};

const PLAIN_TEXT: &str = "public.utf8-plain-text";
/// nspasteboard.org conventions read by clipboard managers.
const TRANSIENT: &str = "org.nspasteboard.TransientType";
const CONCEALED: &str = "org.nspasteboard.ConcealedType";
const MAX_ITEMS: usize = 256;
const MAX_BYTES: usize = 64 << 20;
const SNAPSHOT_LIMIT: Duration = Duration::from_millis(250);
/// Leave the withdrawn offer in place while a delayed Cmd+V drains.
const LATE_PASTE_GRACE: Duration = Duration::from_secs(2);
/// How long the transcript stays offered waiting for a request.
pub(crate) const REQUEST_DEADLINE_SECONDS: f64 = 1.5;
/// After a request, how long before the previous clipboard is restored.
pub(crate) const RESTORE_GRACE_SECONDS: f64 = 0.5;

/// Previous clipboard contents, already prepared as the items a restore
/// writes, and the change count they were read at. Held in memory only until
/// restoration or expiry.
pub(crate) struct Saved {
    generation: isize,
    items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>>,
}

/// Greta's transcript write: the change count returned when Greta took
/// ownership, and the provider that supplies the transcript.
pub(crate) struct Lease {
    generation: isize,
    provider: Retained<Provider>,
    on_miss: Option<Box<dyn FnOnce()>>,
}

/// Check every item's metadata before reading any payload. Preserve all
/// representations in item order or abandon the entire snapshot. A synchronous
/// AppKit call can overrun the budget, so check again after the last one.
fn prepare_items<T>(
    kinds: &[Vec<String>],
    elapsed: impl Fn() -> Duration,
    new: impl Fn() -> T,
    mut copy: impl FnMut(usize, &str, &T, usize) -> Option<usize>,
) -> Option<Vec<T>> {
    if kinds.len() > MAX_ITEMS
        || kinds.iter().any(|types| {
            types.is_empty()
                || types
                    .iter()
                    .any(|t| matches!(t.as_str(), CONCEALED | TRANSIENT))
        })
    {
        return None;
    }
    let mut remaining = MAX_BYTES;
    let mut saved = Vec::with_capacity(kinds.len());
    for (index, types) in kinds.iter().enumerate() {
        let item = new();
        for kind in types {
            if elapsed() >= SNAPSHOT_LIMIT {
                return None;
            }
            remaining = remaining.checked_sub(copy(index, kind, &item, remaining)?)?;
        }
        saved.push(item);
    }
    (elapsed() < SNAPSHOT_LIMIT).then_some(saved)
}

/// None means the clipboard must be left alone. A concurrent copy aborts
/// delivery altogether.
pub(crate) fn snapshot() -> Result<Option<Saved>, String> {
    let start = Instant::now();
    let pasteboard = NSPasteboard::generalPasteboard();
    let generation = pasteboard.changeCount();
    let Some(items) = pasteboard.pasteboardItems() else {
        return Ok(None);
    };
    if items.len() > MAX_ITEMS {
        return Ok(None);
    }
    let kinds: Vec<Vec<String>> = items
        .iter()
        .map(|item| item.types().iter().map(|kind| kind.to_string()).collect())
        .collect();
    let saved = prepare_items(
        &kinds,
        || start.elapsed(),
        NSPasteboardItem::new,
        |index, kind, copy, remaining| {
            let kind = NSString::from_str(kind);
            let data = items.objectAtIndex(index).dataForType(&kind)?;
            let length = data.length();
            (length <= remaining
                && start.elapsed() < SNAPSHOT_LIMIT
                && copy.setData_forType(&data, &kind))
            .then_some(length)
        },
    );
    if pasteboard.changeCount() != generation {
        return Err("Clipboard changed while reading; use recovery text".into());
    }
    Ok(saved.map(|items| Saved {
        generation,
        items: items
            .into_iter()
            .map(ProtocolObject::from_retained)
            .collect(),
    }))
}

/// Offer `text` lazily as plain text, replacing exactly the snapshotted
/// clipboard. `Err(None)`: the clipboard was not touched (the item could not be
/// prepared, or someone copied after the snapshot). `Err(Some(lease))`: the
/// clipboard was cleared but the write failed.
pub(crate) fn write(text: &str, saved: &Saved) -> Result<Lease, Option<Lease>> {
    let deadline = Instant::now() + Duration::from_secs_f64(REQUEST_DEADLINE_SECONDS);
    let provider = Provider::new(Offer::new(text, deadline));
    let item = NSPasteboardItem::new();
    let plain = NSString::from_str(PLAIN_TEXT);
    let offered = item.setDataProvider_forTypes(
        ProtocolObject::from_ref(&*provider),
        &NSArray::from_slice(&[&*plain]),
    );
    let empty = NSData::new();
    let marked = [TRANSIENT, CONCEALED]
        .iter()
        .all(|kind| item.setData_forType(&empty, &NSString::from_str(kind)));
    if !offered || !marked {
        return Err(None);
    }
    let pasteboard = NSPasteboard::generalPasteboard();
    if pasteboard.changeCount() != saved.generation {
        return Err(None);
    }
    // Keep the transcript out of Universal Clipboard/Handoff.
    let generation =
        pasteboard.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    let lease = Lease {
        generation,
        provider,
        on_miss: None,
    };
    let item = ProtocolObject::<dyn NSPasteboardWriting>::from_retained(item);
    let items = NSArray::from_retained_slice(&[item]);
    // A copy after the clear must not receive Greta's item appended to it.
    if pasteboard.changeCount() == generation && pasteboard.writeObjects(&items) {
        Ok(lease)
    } else {
        Err(Some(lease))
    }
}

pub(crate) fn requested(lease: &Lease) -> bool {
    lease.provider.ivars().requested()
}

pub(crate) fn expired(lease: &Lease) -> bool {
    lease.provider.ivars().expired(Instant::now())
}

pub(crate) fn invalidate(lease: &Lease) {
    lease.provider.ivars().withdraw();
}

pub(crate) fn owns(lease: &Lease) -> bool {
    NSPasteboard::generalPasteboard().changeCount() == lease.generation
}

/// Restore the prepared snapshot only while `lease` still owns the clipboard,
/// and write it only while the clear Greta just made is still current.
pub(crate) fn restore(lease: &Lease, saved: Saved) -> Restore {
    let items = NSArray::from_retained_slice(&saved.items);
    let pasteboard = NSPasteboard::generalPasteboard();
    if pasteboard.changeCount() != lease.generation {
        return Restore::LeftUserCopy;
    }
    let generation =
        pasteboard.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    if saved.items.is_empty() {
        Restore::Restored
    } else if pasteboard.changeCount() != generation {
        Restore::LeftUserCopy
    } else if pasteboard.writeObjects(&items) {
        Restore::Restored
    } else {
        Restore::WriteFailed
    }
}

/// The transcript offer behind the lazy provider. Only a request before the
/// deadline receives the transcript (once) and counts as requested; a late or
/// withdrawn request receives nothing. A request may come from a clipboard
/// utility, so it is never proof of insertion.
pub(crate) struct Offer {
    state: Mutex<OfferState>,
    deadline: Instant,
}

struct OfferState {
    text: Option<String>,
    requested: Option<Instant>,
}

impl Offer {
    pub(crate) fn new(text: &str, deadline: Instant) -> Self {
        Self {
            state: Mutex::new(OfferState {
                text: Some(text.to_owned()),
                requested: None,
            }),
            deadline,
        }
    }

    pub(crate) fn supply(&self, now: Instant) -> Option<String> {
        if self.expired(now) {
            self.withdraw();
            return None;
        }
        let mut state = self.state.lock().ok()?;
        let text = state.text.take()?;
        state.requested = Some(now);
        Some(text)
    }

    pub(crate) fn withdraw(&self) {
        self.state.lock().map(|mut state| state.text.take()).ok();
    }

    pub(crate) fn expired(&self, now: Instant) -> bool {
        now > self.deadline
    }

    pub(crate) fn requested(&self) -> bool {
        self.requested_at().is_some()
    }

    fn requested_at(&self) -> Option<Instant> {
        self.state.lock().ok()?.requested
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements and Provider has no Drop.
    #[unsafe(super(NSObject))]
    #[name = "GretaFlowCompatPasteProvider"]
    #[ivars = Offer]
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
            if let Some(text) = self.ivars().supply(Instant::now()) {
                item.setString_forType(&NSString::from_str(&text), kind);
            }
        }

        #[unsafe(method(pasteboardFinishedWithDataProvider:))]
        fn finished(&self, _pasteboard: &NSPasteboard) {
            self.ivars().withdraw();
        }
    }
);

impl Provider {
    fn new(offer: Offer) -> Retained<Self> {
        let this = Self::alloc().set_ivars(offer);
        unsafe { msg_send![super(this), init] }
    }
}

/// Bundle identifier and launch time distinguish a relaunched app that reuses
/// a pid. An app launched outside LaunchServices may lack either; the missing
/// part is left empty so the rest still identifies the instance.
pub(crate) fn app_identity(pid: i32) -> Option<(String, u64)> {
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .filter(|app| !app.isTerminated())?;
    let bundle = app
        .bundleIdentifier()
        .map(|bundle| bundle.to_string())
        .unwrap_or_default();
    let launched = app
        .launchDate()
        .map_or(0, |date| date.timeIntervalSinceReferenceDate().to_bits());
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

/// Run on the recognition worker, never on the hotkey or main thread.
/// Delivery checks live state again even if this bounded wait times out.
pub(crate) fn wait_for_release(held: impl Fn() -> bool, pause: impl Fn(Duration)) {
    for _ in 0..40 {
        if !held() {
            break;
        }
        pause(Duration::from_millis(10));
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

/// Post exactly one Command+key down/up pair at the HID event tap, so it goes
/// to whatever app is frontmost. The caller's `still_safe` check (same
/// frontmost app, keys released, no secure input) runs immediately before
/// posting. Both events are created first, so an error means nothing was sent.
///
/// HID was chosen from the live check: process-targeted posting
/// (`post_to_pid`) reached no destination, while HID posting pasted in a
/// terminal and in browser text fields.
pub(crate) fn post_paste(key: u16, still_safe: impl FnOnce() -> bool) -> Result<(), String> {
    use core_graphics::event::CGEventTapLocation;
    post_chord(key, still_safe, |event| event.post(CGEventTapLocation::HID))
}

fn post_chord(
    key: u16,
    still_safe: impl FnOnce() -> bool,
    mut post: impl FnMut(&CGEvent),
) -> Result<(), String> {
    let error = || "Cannot create paste event; transcript retained for recovery".to_string();
    let source = CGEventSource::new(CGEventSourceStateID::Private).map_err(|_| error())?;
    let down = CGEvent::new_keyboard_event(source.clone(), key, true).map_err(|_| error())?;
    let up = CGEvent::new_keyboard_event(source, key, false).map_err(|_| error())?;
    for event in [&down, &up] {
        event.set_flags(CGEventFlags::CGEventFlagCommand);
    }
    if !still_safe() {
        return Err("Destination or key state changed before paste".into());
    }
    post(&down);
    post(&up);
    Ok(())
}

type Step = fn(Lease, Saved, Stage);
type Pending = (Lease, Saved, Stage, Step);

thread_local! {
    /// At most one pending cleanup step, owned by the main thread.
    static PENDING: RefCell<Option<Pending>> = const { RefCell::new(None) };
}

/// Run `step` for `stage` from a one-shot main run-loop timer, unless
/// `take_deferred` claims it first. Nothing blocks or spins the run loop.
/// Callers schedule only into an empty slot: a new paste refuses while one is
/// pending, and the timer takes its slot before scheduling the grace step.
pub(crate) fn defer(lease: Lease, saved: Saved, stage: Stage, step: Step) {
    let mut delay = cleanup_delay(stage, lease.provider.ivars(), Instant::now());
    if stage == Stage::Offered {
        // Observe an early request without blocking the provider or main loop.
        delay = delay.min(Duration::from_millis(25));
    }
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        debug_assert!(
            p.is_none(),
            "only one compatibility paste cleanup may be pending"
        );
        *p = Some((lease, saved, stage, step));
    });
    extern "C" fn fire(_: CFRunLoopTimerRef, _: *mut c_void) {
        let pending = PENDING.with(|p| p.borrow_mut().take());
        if let Some((lease, saved, stage, step)) = pending {
            if stage == Stage::Offered && !requested(&lease) && !expired(&lease) {
                defer(lease, saved, stage, step);
                return;
            }
            step(lease, saved, stage);
        }
    }
    let mut context = CFRunLoopTimerContext {
        version: 0,
        info: std::ptr::null_mut(),
        retain: None,
        release: None,
        copyDescription: None,
    };
    let timer = CFRunLoopTimer::new(
        unsafe { CFAbsoluteTimeGetCurrent() } + delay.as_secs_f64(),
        0.,
        0,
        0,
        fire,
        &mut context,
    );
    CFRunLoop::get_main().add_timer(&timer, unsafe { kCFRunLoopCommonModes });
}

/// Called on the main thread immediately after a successful post.
pub(crate) fn on_unrequested(callback: impl FnOnce() + 'static) {
    PENDING.with(|p| {
        if let Some((lease, ..)) = p.borrow_mut().as_mut() {
            lease.on_miss = Some(Box::new(callback));
        }
    });
}

pub(crate) fn notify_miss(lease: &mut Lease) {
    if let Some(callback) = lease.on_miss.take() {
        callback();
    }
}

pub(crate) fn cleanup_delay(stage: Stage, offer: &Offer, now: Instant) -> Duration {
    match stage {
        Stage::Offered if offer.requested() => Duration::ZERO,
        Stage::Offered => offer.deadline.saturating_duration_since(now),
        Stage::Requested => (offer.requested_at().unwrap_or(now)
            + Duration::from_secs_f64(RESTORE_GRACE_SECONDS))
        .saturating_duration_since(now),
        Stage::Withdrawn => LATE_PASTE_GRACE,
    }
}

pub(crate) fn take_deferred() -> Option<(Lease, Saved, Stage)> {
    PENDING.with(|p| {
        p.borrow_mut()
            .take()
            .map(|(lease, saved, stage, _)| (lease, saved, stage))
    })
}

pub(crate) fn has_deferred() -> bool {
    PENDING.with(|p| p.borrow().is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_preserves_every_type_and_item_in_order() {
        let kinds = vec![
            vec![PLAIN_TEXT.into(), "public.rtf".into(), "public.html".into()],
            vec!["public.png".into(), "public.tiff".into()],
            vec!["public.file-url".into(), "custom.metadata".into()],
            vec!["public.file-url".into()],
        ];
        let mut bytes = 0;
        let saved = prepare_items(
            &kinds,
            || Duration::ZERO,
            RefCell::<Vec<String>>::default,
            |index, kind, item, remaining| {
                assert_eq!(remaining, MAX_BYTES - bytes);
                let mut item = item.borrow_mut();
                assert_eq!(kinds[index][item.len()], kind);
                item.push(kind.into());
                bytes += kind.len();
                Some(kind.len())
            },
        )
        .unwrap();
        assert_eq!(
            saved
                .into_iter()
                .map(RefCell::into_inner)
                .collect::<Vec<_>>(),
            kinds
        );
        assert_eq!(
            prepare_items(&[], || Duration::ZERO, || (), |_, _, _, _| unreachable!()),
            Some(vec![])
        );
    }

    #[test]
    fn unsafe_or_incomplete_snapshot_never_publishes_partial_data() {
        for marker in [CONCEALED, TRANSIENT] {
            let kinds = [vec![PLAIN_TEXT.into()], vec![marker.into()]];
            assert!(prepare_items(
                &kinds,
                || Duration::ZERO,
                || (),
                |_, _, _, _| panic!("must check all markers before reading any data")
            )
            .is_none());
        }
        let kinds = [vec![PLAIN_TEXT.into()], vec!["public.tiff".into()]];
        for last in [None, Some(MAX_BYTES)] {
            assert!(prepare_items(
                &kinds,
                || Duration::ZERO,
                || (),
                |index, _, _, _| if index == 0 { Some(1) } else { last }
            )
            .is_none());
        }
        let elapsed = std::cell::Cell::new(Duration::ZERO);
        assert!(prepare_items(
            &kinds,
            || elapsed.get(),
            || (),
            |_, _, _, _| {
                elapsed.set(SNAPSHOT_LIMIT);
                Some(1)
            }
        )
        .is_none());
    }

    #[test]
    fn paste_posts_one_command_chord_only_when_still_safe() {
        use core_graphics::event::EventField;
        const V: u16 = 9;
        let mut posted = Vec::new();
        let refused = post_chord(V, || false, |e| posted.push(e.clone()));
        assert!(refused.is_err());
        assert!(posted.is_empty());

        post_chord(V, || true, |e| posted.push(e.clone())).unwrap();
        let keys: Vec<_> = posted
            .iter()
            .map(|e| {
                assert!(e.get_flags().contains(CGEventFlags::CGEventFlagCommand));
                e.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE)
            })
            .collect();
        assert_eq!(keys, [i64::from(V), i64::from(V)]);
        use core_graphics::event::CGEventType;
        let types: Vec<_> = posted.iter().map(|e| e.get_type() as u32).collect();
        assert_eq!(
            types,
            [CGEventType::KeyDown as u32, CGEventType::KeyUp as u32]
        );
    }

    #[test]
    fn waiting_for_a_stuck_key_is_bounded() {
        let waited = std::cell::Cell::new(Duration::ZERO);
        wait_for_release(|| true, |step| waited.set(waited.get() + step));
        assert_eq!(waited.get(), Duration::from_millis(400));
        wait_for_release(|| false, |_| panic!("already released"));
    }

    #[test]
    fn cleanup_steps_fire_at_the_documented_times() {
        // docs/COMPATIBILITY_PASTE.md: the request deadline is 1.5 s after the
        // write and the grace is 0.5 s. 800 ms of checks before the chord
        // leave 700 ms, not a fresh 1.5 s.
        let write = Instant::now();
        let offer = Offer::new("text", write + Duration::from_millis(1500));
        let scheduled = write + Duration::from_millis(800);
        assert_eq!(
            cleanup_delay(Stage::Offered, &offer, scheduled),
            Duration::from_millis(700)
        );
        assert_eq!(
            cleanup_delay(Stage::Offered, &offer, write + Duration::from_millis(1600)),
            Duration::ZERO
        );
        assert_eq!(offer.supply(scheduled).as_deref(), Some("text"));
        assert_eq!(
            cleanup_delay(Stage::Requested, &offer, scheduled),
            Duration::from_millis(500)
        );
        assert_eq!(
            cleanup_delay(
                Stage::Requested,
                &offer,
                scheduled + Duration::from_millis(25)
            ),
            Duration::from_millis(475)
        );
    }

    #[test]
    fn offer_supplies_once_and_only_before_its_deadline() {
        let start = Instant::now();
        let deadline = start + Duration::from_secs_f64(REQUEST_DEADLINE_SECONDS);
        let offer = Offer::new("text", deadline);
        assert!(!offer.requested());
        assert_eq!(offer.supply(start).as_deref(), Some("text"));
        assert!(offer.requested());
        assert_eq!(offer.supply(start), None);

        // A request serviced after the deadline, even before cleanup runs,
        // receives nothing and does not count as requested.
        let late = Offer::new("text", deadline);
        assert_eq!(late.supply(deadline + Duration::from_millis(1)), None);
        assert!(!late.requested());
        assert_eq!(late.supply(start), None);

        // A withdrawn offer supplies nothing, including callbacks after cleanup.
        let withdrawn = Offer::new("text", deadline);
        withdrawn.withdraw();
        assert_eq!(withdrawn.supply(start), None);
        assert!(!withdrawn.requested());
    }
}
