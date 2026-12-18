//! Opt-in "take meeting notes?" prompt.
//!
//! While the setting is on (default off), a background thread checks every
//! ~2 s whether an allowlisted meeting app is running (NSWorkspace) and is
//! capturing microphone input (Core Audio process objects, macOS 14.2+). Only
//! two Core Audio process properties are read — bundle ID and "is running
//! input" — and anything outside the allowlist is dropped in memory, never
//! stored or logged. No audio, window titles, URLs, calendars or network.
//!
//! After the same app has captured input for at least five seconds, and
//! Greta is neither recording a meeting nor dictating, one notification is
//! posted for that input session. "Take notes" opens MEETINGS with a confirm
//! panel; recording only starts when the user presses Start there (the
//! existing `meeting_start`). "Not now" snoozes until the app stops
//! capturing input.

use serde::Serialize;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

use crate::locks::MutexExt;
use crate::AppState;

/// Allowlisted meeting apps: bundle id and display name.
pub(crate) const APPS: &[(&str, &str)] = &[
    ("us.zoom.xos", "Zoom"),
    ("com.microsoft.teams2", "Microsoft Teams"),
    ("com.microsoft.teams", "Microsoft Teams (classic)"),
    ("com.cisco.webexmeetingsapp", "Webex Meetings"),
    ("com.webex.meetingmanager", "Webex"),
    ("com.apple.FaceTime", "FaceTime"),
    ("com.tinyspeck.slackmacgap", "Slack"),
];

const POLL: Duration = Duration::from_secs(2);
const DEBOUNCE_MS: u64 = 5_000;

pub use crate::config::PromptConfig;

/// Map a bundle id onto its allowlist entry (helpers such as
/// `<allowed>.helper` count as the parent app). Anything else is `None`.
pub(crate) fn allowlisted(bundle: &str) -> Option<&'static str> {
    APPS.iter().map(|(id, _)| *id).find(|id| {
        bundle == *id
            || bundle
                .strip_prefix(id)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

pub(crate) fn app_name(bundle: &str) -> &'static str {
    APPS.iter()
        .find(|(id, _)| *id == bundle)
        .map(|(_, name)| *name)
        .unwrap_or("A meeting app")
}

#[derive(Debug, Default)]
struct Session {
    since_ms: u64,
    notified: bool,
    snoozed: bool,
}

/// Debounce/dedup state machine fed with synthetic or real signals.
#[derive(Debug, Default)]
pub(crate) struct Detector {
    sessions: HashMap<&'static str, Session>,
}

impl Detector {
    /// `capturing` holds allowlisted apps currently capturing input. Returns
    /// the apps to ask about now (at most once per continuous session).
    pub(crate) fn observe(
        &mut self,
        now_ms: u64,
        capturing: &[&'static str],
        greta_busy: bool,
        never_ask: &[String],
    ) -> Vec<&'static str> {
        // Input stopped: the session (and its dedup/snooze) ends.
        self.sessions.retain(|id, _| capturing.contains(id));
        let mut ask = Vec::new();
        for &id in capturing {
            let s = self.sessions.entry(id).or_insert(Session {
                since_ms: now_ms,
                ..Session::default()
            });
            let due = now_ms.saturating_sub(s.since_ms) >= DEBOUNCE_MS;
            if due && !s.notified && !s.snoozed && !greta_busy && !never_ask.iter().any(|n| n == id)
            {
                s.notified = true;
                ask.push(id);
            }
        }
        ask
    }

    /// "Not now": stay quiet until this app stops capturing input.
    pub(crate) fn snooze(&mut self, bundle: &str) {
        if let Some(s) = self.sessions.iter_mut().find(|(id, _)| **id == bundle) {
            s.1.snoozed = true;
        }
    }
}

/// Source of the two signals. `Err` means the platform can't say (Core Audio
/// process objects missing or failing); the feature then reports unavailable.
pub(crate) trait Probe {
    fn running(&mut self) -> Result<Vec<String>, ()>;
    fn capturing_input(&mut self) -> Result<Vec<String>, ()>;
}

#[derive(Debug, PartialEq)]
pub(crate) enum Tick {
    Disabled,
    Unavailable,
    Ask(Vec<&'static str>),
}

/// One poll. Does not touch the probe at all while disabled.
pub(crate) fn tick(
    cfg: &PromptConfig,
    probe: &mut dyn Probe,
    detector: &mut Detector,
    now_ms: u64,
    greta_busy: bool,
) -> Tick {
    if !cfg.enabled {
        *detector = Detector::default();
        return Tick::Disabled;
    }
    let (Ok(running), Ok(capturing)) = (probe.running(), probe.capturing_input()) else {
        *detector = Detector::default();
        return Tick::Unavailable;
    };
    let running: Vec<&'static str> = running.iter().filter_map(|b| allowlisted(b)).collect();
    let mut active: Vec<&'static str> = capturing
        .iter()
        .filter_map(|b| allowlisted(b))
        .filter(|id| running.contains(id))
        .collect();
    active.sort_unstable();
    active.dedup();
    Tick::Ask(detector.observe(now_ms, &active, greta_busy, &cfg.never_ask))
}

/// What a notification action does. None of these start recording.
#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    /// Open MEETINGS with the confirm panel for this app.
    Confirm(&'static str),
    Snooze(&'static str),
    Ignore,
}

pub(crate) fn action_for(action_id: &str, request_id: &str) -> Action {
    let Some(bundle) = request_id
        .strip_prefix(REQUEST_PREFIX)
        .and_then(allowlisted)
    else {
        return Action::Ignore;
    };
    match action_id {
        ACTION_TAKE | DEFAULT_ACTION => Action::Confirm(bundle),
        ACTION_NOT_NOW => Action::Snooze(bundle),
        _ => Action::Ignore,
    }
}

const REQUEST_PREFIX: &str = "greta.meeting.";
const CATEGORY: &str = "greta.meeting-prompt";
const ACTION_TAKE: &str = "greta.take-notes";
const ACTION_NOT_NOW: &str = "greta.not-now";
const DEFAULT_ACTION: &str = "com.apple.UNNotificationDefaultActionIdentifier";

// ---- shared runtime state ----

#[derive(Default)]
struct Shared {
    cfg: Mutex<PromptConfig>,
    wake: Condvar,
    detector: Mutex<Detector>,
    pending: Mutex<Option<&'static str>>,
    /// "off", "active", or "unavailable".
    status: Mutex<&'static str>,
    /// "unknown", "not-determined", "denied", "allowed", "unsupported".
    permission: Mutex<&'static str>,
}

fn shared() -> &'static Shared {
    static S: OnceLock<Shared> = OnceLock::new();
    S.get_or_init(Shared::default)
}

static APP: OnceLock<AppHandle> = OnceLock::new();

pub(crate) fn spawn(app: &AppHandle, cfg: PromptConfig) {
    let _ = APP.set(app.clone());
    let enabled = cfg.enabled;
    *shared().cfg.lock_recover() = cfg;
    if enabled {
        notify::install();
        notify::refresh_permission();
    }
    let app = app.clone();
    let spawned = std::thread::Builder::new()
        .name("meeting-detect".into())
        .spawn(move || run(app));
    if let Err(e) = spawned {
        log::warn!("meeting detection thread failed to start: {e}");
    }
}

fn run(app: AppHandle) {
    let s = shared();
    let start = Instant::now();
    let mut probe = platform::System;
    loop {
        let cfg = {
            let mut cfg = s.cfg.lock_recover();
            while !cfg.enabled {
                *s.status.lock_recover() = "off";
                *s.detector.lock_recover() = Detector::default();
                cfg = match s.wake.wait(cfg) {
                    Ok(c) => c,
                    Err(p) => p.into_inner(),
                };
            }
            cfg.clone()
        };
        let busy = {
            let st = app.state::<AppState>();
            st.meeting.is_active()
                || st.recording.load(Ordering::SeqCst)
                || st.processing.load(Ordering::SeqCst)
        };
        let now_ms = start.elapsed().as_millis() as u64;
        let result = tick(
            &cfg,
            &mut probe,
            &mut s.detector.lock_recover(),
            now_ms,
            busy,
        );
        *s.status.lock_recover() = match result {
            Tick::Unavailable => "unavailable",
            _ => "active",
        };
        if let Tick::Ask(apps) = result {
            for bundle in apps {
                ask(&app, &cfg, bundle);
            }
        }
        let guard = s.cfg.lock_recover();
        let _ = s.wake.wait_timeout(guard, POLL);
    }
}

fn ask(app: &AppHandle, cfg: &PromptConfig, bundle: &'static str) {
    let posted = *shared().permission.lock_recover() == "allowed" && notify::post(bundle);
    if !posted && cfg.in_app_prompt {
        open_confirm(app, bundle);
    }
}

fn open_confirm(app: &AppHandle, bundle: &'static str) {
    *shared().pending.lock_recover() = Some(bundle);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        crate::setup::open_main_window_at(&handle, Some("meetings"));
    });
}

fn handle_response(action_id: &str, request_id: &str) {
    let Some(app) = APP.get() else { return };
    match action_for(action_id, request_id) {
        Action::Confirm(bundle) => open_confirm(app, bundle),
        Action::Snooze(bundle) => shared().detector.lock_recover().snooze(bundle),
        Action::Ignore => {}
    }
}

// ---- commands ----

#[derive(Serialize)]
pub(crate) struct AppRow {
    bundle: &'static str,
    name: &'static str,
    never_ask: bool,
}

#[derive(Serialize)]
pub(crate) struct DetectState {
    enabled: bool,
    in_app_prompt: bool,
    status: &'static str,
    permission: &'static str,
    apps: Vec<AppRow>,
    /// App name for the MEETINGS confirm panel, if the user chose "Take notes".
    pending: Option<&'static str>,
}

#[tauri::command]
pub(crate) fn meeting_detect_state() -> DetectState {
    let s = shared();
    let cfg = s.cfg.lock_recover().clone();
    DetectState {
        enabled: cfg.enabled,
        in_app_prompt: cfg.in_app_prompt,
        status: if cfg.enabled {
            *s.status.lock_recover()
        } else {
            "off"
        },
        permission: *s.permission.lock_recover(),
        apps: APPS
            .iter()
            .map(|(bundle, name)| AppRow {
                bundle,
                name,
                never_ask: cfg.never_ask.iter().any(|n| n == bundle),
            })
            .collect(),
        pending: s.pending.lock_recover().map(app_name),
    }
}

fn update(app: &AppHandle, change: impl FnOnce(&mut PromptConfig)) -> PromptConfig {
    let mut cfg = crate::config::Config::load();
    change(&mut cfg.meeting_prompt);
    cfg.save();
    let next = cfg.meeting_prompt.clone();
    app.state::<AppState>().cfg.lock_recover().meeting_prompt = next.clone();
    *shared().cfg.lock_recover() = next.clone();
    shared().wake.notify_all();
    next
}

#[tauri::command]
pub(crate) fn meeting_detect_set(
    app: AppHandle,
    enabled: bool,
    in_app_prompt: Option<bool>,
) -> Result<DetectState, String> {
    crate::features::require_meeting_notes()?;
    let next = update(&app, |c| {
        c.enabled = enabled;
        if let Some(v) = in_app_prompt {
            c.in_app_prompt = v;
        }
    });
    if next.enabled {
        // Authorization is requested only here, when the user opts in.
        notify::install();
        notify::request_authorization();
    }
    Ok(meeting_detect_state())
}

#[tauri::command]
pub(crate) fn meeting_detect_never(
    app: AppHandle,
    bundle: String,
    never: bool,
) -> Result<DetectState, String> {
    crate::features::require_meeting_notes()?;
    let Some(id) = APPS.iter().map(|(id, _)| *id).find(|id| *id == bundle) else {
        return Err("Unknown app.".into());
    };
    update(&app, |c| {
        c.never_ask.retain(|b| b != id);
        if never {
            c.never_ask.push(id.to_string());
        }
    });
    Ok(meeting_detect_state())
}

#[tauri::command]
pub(crate) fn meeting_prompt_dismiss() {
    *shared().pending.lock_recover() = None;
}

// ---- platform probe ----

mod platform {
    use core_foundation::base::TCFType;
    use core_foundation::string::{CFString, CFStringRef};
    use coreaudio_sys::{
        kAudioHardwarePropertyProcessObjectList, kAudioObjectPropertyElementMain,
        kAudioObjectPropertyScopeGlobal, kAudioObjectSystemObject, kAudioProcessPropertyBundleID,
        kAudioProcessPropertyIsRunningInput, AudioObjectGetPropertyData,
        AudioObjectGetPropertyDataSize, AudioObjectID, AudioObjectPropertyAddress,
    };
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;

    pub(super) struct System;

    fn address(selector: u32) -> AudioObjectPropertyAddress {
        AudioObjectPropertyAddress {
            mSelector: selector,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        }
    }

    impl super::Probe for System {
        fn running(&mut self) -> Result<Vec<String>, ()> {
            let cls = AnyClass::get(c"NSWorkspace").ok_or(())?;
            objc2::rc::autoreleasepool(|_| {
                let ws: Option<Retained<AnyObject>> = unsafe { msg_send![cls, sharedWorkspace] };
                let ws = ws.ok_or(())?;
                let apps: Option<Retained<AnyObject>> =
                    unsafe { msg_send![&*ws, runningApplications] };
                let apps = apps.ok_or(())?;
                let count: usize = unsafe { msg_send![&*apps, count] };
                let mut out = Vec::new();
                for i in 0..count {
                    let app: Option<Retained<AnyObject>> =
                        unsafe { msg_send![&*apps, objectAtIndex: i] };
                    let Some(app) = app else { continue };
                    let id: Option<Retained<NSString>> =
                        unsafe { msg_send![&*app, bundleIdentifier] };
                    if let Some(id) = id.map(|s| s.to_string()) {
                        // Only allowlisted ids leave this function.
                        if super::allowlisted(&id).is_some() {
                            out.push(id);
                        }
                    }
                }
                Ok(out)
            })
        }

        fn capturing_input(&mut self) -> Result<Vec<String>, ()> {
            let list = address(kAudioHardwarePropertyProcessObjectList);
            let mut size = 0u32;
            let status = unsafe {
                AudioObjectGetPropertyDataSize(
                    kAudioObjectSystemObject,
                    &list,
                    0,
                    std::ptr::null(),
                    &mut size,
                )
            };
            if status != 0 {
                return Err(());
            }
            let mut ids =
                vec![0 as AudioObjectID; size as usize / std::mem::size_of::<AudioObjectID>()];
            let mut size = std::mem::size_of_val(ids.as_slice()) as u32;
            let status = unsafe {
                AudioObjectGetPropertyData(
                    kAudioObjectSystemObject,
                    &list,
                    0,
                    std::ptr::null(),
                    &mut size,
                    ids.as_mut_ptr().cast(),
                )
            };
            if status != 0 {
                return Err(());
            }
            ids.truncate(size as usize / std::mem::size_of::<AudioObjectID>());
            let mut out = Vec::new();
            for id in ids {
                let mut running = 0u32;
                let mut size = std::mem::size_of::<u32>() as u32;
                let addr = address(kAudioProcessPropertyIsRunningInput);
                let status = unsafe {
                    AudioObjectGetPropertyData(
                        id,
                        &addr,
                        0,
                        std::ptr::null(),
                        &mut size,
                        (&mut running as *mut u32).cast(),
                    )
                };
                if status != 0 || running == 0 {
                    continue;
                }
                let mut name: CFStringRef = std::ptr::null();
                let mut size = std::mem::size_of::<CFStringRef>() as u32;
                let addr = address(kAudioProcessPropertyBundleID);
                let status = unsafe {
                    AudioObjectGetPropertyData(
                        id,
                        &addr,
                        0,
                        std::ptr::null(),
                        &mut size,
                        (&mut name as *mut CFStringRef).cast(),
                    )
                };
                if status != 0 || name.is_null() {
                    continue;
                }
                // The property returns a +1 reference.
                let bundle = unsafe { CFString::wrap_under_create_rule(name) }.to_string();
                if super::allowlisted(&bundle).is_some() {
                    out.push(bundle);
                }
            }
            Ok(out)
        }
    }
}

// ---- UserNotifications ----

mod notify {
    use super::{handle_response, shared, ACTION_NOT_NOW, ACTION_TAKE, CATEGORY, REQUEST_PREFIX};
    use crate::locks::MutexExt;
    use block2::{Block, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::{define_class, msg_send, AllocAnyThread};
    use objc2_foundation::{NSObject, NSString};
    use std::sync::Once;

    #[link(name = "UserNotifications", kind = "framework")]
    extern "C" {}

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "GretaMeetingPromptDelegate"]
        struct Delegate;

        impl Delegate {
            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(&self, _center: &AnyObject, response: &AnyObject, done: &Block<dyn Fn()>) {
                let action: Option<Retained<NSString>> = unsafe { msg_send![response, actionIdentifier] };
                let note: Option<Retained<AnyObject>> = unsafe { msg_send![response, notification] };
                let request: Option<Retained<AnyObject>> =
                    note.and_then(|n| unsafe { msg_send![&*n, request] });
                let id: Option<Retained<NSString>> = request.and_then(|r| unsafe { msg_send![&*r, identifier] });
                if let (Some(action), Some(id)) = (action, id) {
                    handle_response(&action.to_string(), &id.to_string());
                }
                done.call(());
            }

            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(&self, _center: &AnyObject, _note: &AnyObject, done: &Block<dyn Fn(usize)>) {
                // Banner | List, so it shows even while Greta is frontmost.
                done.call(((1 << 4) | (1 << 3),));
            }
        }
    );

    /// UNUserNotificationCenter needs a bundled app; raw dev binaries have
    /// no bundle id and would raise.
    fn center() -> Option<Retained<AnyObject>> {
        let bundle_cls = AnyClass::get(c"NSBundle")?;
        let main: Option<Retained<AnyObject>> = unsafe { msg_send![bundle_cls, mainBundle] };
        let id: Option<Retained<NSString>> =
            main.and_then(|b| unsafe { msg_send![&*b, bundleIdentifier] });
        id?;
        let cls = AnyClass::get(c"UNUserNotificationCenter")?;
        unsafe { msg_send![cls, currentNotificationCenter] }
    }

    fn nsstr(s: &str) -> Retained<NSString> {
        NSString::from_str(s)
    }

    pub(super) fn install() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let Some(center) = center() else {
                *shared().permission.lock_recover() = "unsupported";
                return;
            };
            let delegate: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(), init] };
            let _: () = unsafe { msg_send![&*center, setDelegate: &*delegate] };
            // The center holds its delegate weakly; keep ours for the app's life.
            std::mem::forget(delegate);
            let (Some(action_cls), Some(cat_cls), Some(set_cls), Some(arr_cls)) = (
                AnyClass::get(c"UNNotificationAction"),
                AnyClass::get(c"UNNotificationCategory"),
                AnyClass::get(c"NSSet"),
                AnyClass::get(c"NSArray"),
            ) else {
                return;
            };
            let take: Retained<AnyObject> = unsafe {
                msg_send![action_cls, actionWithIdentifier: &*nsstr(ACTION_TAKE), title: &*nsstr("Take notes"), options: 1usize << 2]
            };
            let later: Retained<AnyObject> = unsafe {
                msg_send![action_cls, actionWithIdentifier: &*nsstr(ACTION_NOT_NOW), title: &*nsstr("Not now"), options: 0usize]
            };
            let items: [*const AnyObject; 2] = [&*take, &*later];
            let actions: Retained<AnyObject> =
                unsafe { msg_send![arr_cls, arrayWithObjects: items.as_ptr(), count: 2usize] };
            let empty: Retained<AnyObject> = unsafe { msg_send![arr_cls, array] };
            let category: Retained<AnyObject> = unsafe {
                msg_send![cat_cls, categoryWithIdentifier: &*nsstr(CATEGORY), actions: &*actions, intentIdentifiers: &*empty, options: 0usize]
            };
            let set: Retained<AnyObject> = unsafe { msg_send![set_cls, setWithObject: &*category] };
            let _: () = unsafe { msg_send![&*center, setNotificationCategories: &*set] };
        });
    }

    pub(super) fn refresh_permission() {
        let Some(center) = center() else {
            *shared().permission.lock_recover() = "unsupported";
            return;
        };
        let handler = RcBlock::new(|settings: *mut AnyObject| {
            let Some(settings) = (unsafe { settings.as_ref() }) else {
                return;
            };
            let status: isize = unsafe { msg_send![settings, authorizationStatus] };
            *shared().permission.lock_recover() = match status {
                0 => "not-determined",
                1 => "denied",
                _ => "allowed",
            };
        });
        let _: () =
            unsafe { msg_send![&*center, getNotificationSettingsWithCompletionHandler: &*handler] };
    }

    pub(super) fn request_authorization() {
        let Some(center) = center() else {
            *shared().permission.lock_recover() = "unsupported";
            return;
        };
        let handler = RcBlock::new(|_granted: Bool, _error: *mut AnyObject| refresh_permission());
        // Alert | Sound.
        let options: usize = (1 << 2) | (1 << 1);
        let _: () = unsafe {
            msg_send![&*center, requestAuthorizationWithOptions: options, completionHandler: &*handler]
        };
    }

    /// Post the prompt; `false` if notifications can't be used.
    pub(super) fn post(bundle: &'static str) -> bool {
        let (Some(center), Some(content_cls), Some(req_cls)) = (
            center(),
            AnyClass::get(c"UNMutableNotificationContent"),
            AnyClass::get(c"UNNotificationRequest"),
        ) else {
            return false;
        };
        let content: Retained<AnyObject> = unsafe { msg_send![content_cls, new] };
        let title = format!("{} is using your microphone", super::app_name(bundle));
        let _: () = unsafe { msg_send![&*content, setTitle: &*nsstr(&title)] };
        let _: () =
            unsafe { msg_send![&*content, setBody: &*nsstr("Take meeting notes with Greta?")] };
        let _: () = unsafe { msg_send![&*content, setCategoryIdentifier: &*nsstr(CATEGORY)] };
        let id = format!("{REQUEST_PREFIX}{bundle}");
        let nil: *const AnyObject = std::ptr::null();
        let request: Retained<AnyObject> = unsafe {
            msg_send![req_cls, requestWithIdentifier: &*nsstr(&id), content: &*content, trigger: nil]
        };
        let nil_handler: *const Block<dyn Fn(*mut AnyObject)> = std::ptr::null();
        let _: () = unsafe {
            msg_send![&*center, addNotificationRequest: &*request, withCompletionHandler: nil_handler]
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthetic probe that counts how often it is consulted.
    #[derive(Default)]
    struct Fake {
        running: Vec<String>,
        capturing: Vec<String>,
        fail: bool,
        calls: usize,
    }

    impl Probe for Fake {
        fn running(&mut self) -> Result<Vec<String>, ()> {
            self.calls += 1;
            Ok(self.running.clone())
        }
        fn capturing_input(&mut self) -> Result<Vec<String>, ()> {
            self.calls += 1;
            if self.fail {
                Err(())
            } else {
                Ok(self.capturing.clone())
            }
        }
    }

    fn on() -> PromptConfig {
        PromptConfig {
            enabled: true,
            ..PromptConfig::default()
        }
    }

    fn zoom_in_call() -> Fake {
        Fake {
            running: vec!["us.zoom.xos".into()],
            capturing: vec!["us.zoom.xos".into()],
            ..Fake::default()
        }
    }

    #[test]
    fn asks_only_after_five_seconds_of_input() {
        let (mut p, mut d) = (zoom_in_call(), Detector::default());
        assert_eq!(tick(&on(), &mut p, &mut d, 0, false), Tick::Ask(vec![]));
        assert_eq!(tick(&on(), &mut p, &mut d, 4_999, false), Tick::Ask(vec![]));
        assert_eq!(
            tick(&on(), &mut p, &mut d, 5_000, false),
            Tick::Ask(vec!["us.zoom.xos"])
        );
    }

    #[test]
    fn asks_once_per_continuous_input_session() {
        let (mut p, mut d) = (zoom_in_call(), Detector::default());
        tick(&on(), &mut p, &mut d, 0, false);
        assert_eq!(
            tick(&on(), &mut p, &mut d, 6_000, false),
            Tick::Ask(vec!["us.zoom.xos"])
        );
        assert_eq!(
            tick(&on(), &mut p, &mut d, 60_000, false),
            Tick::Ask(vec![])
        );
        // Input stops, then a new session starts: one more prompt after 5 s.
        p.capturing.clear();
        tick(&on(), &mut p, &mut d, 62_000, false);
        p.capturing = vec!["us.zoom.xos".into()];
        assert_eq!(
            tick(&on(), &mut p, &mut d, 64_000, false),
            Tick::Ask(vec![])
        );
        assert_eq!(
            tick(&on(), &mut p, &mut d, 69_000, false),
            Tick::Ask(vec!["us.zoom.xos"])
        );
    }

    #[test]
    fn not_now_snoozes_until_input_stops() {
        let (mut p, mut d) = (zoom_in_call(), Detector::default());
        tick(&on(), &mut p, &mut d, 0, false);
        d.snooze("us.zoom.xos");
        assert_eq!(
            tick(&on(), &mut p, &mut d, 10_000, false),
            Tick::Ask(vec![])
        );
        p.capturing.clear();
        tick(&on(), &mut p, &mut d, 12_000, false);
        p.capturing = vec!["us.zoom.xos".into()];
        tick(&on(), &mut p, &mut d, 14_000, false);
        assert_eq!(
            tick(&on(), &mut p, &mut d, 19_000, false),
            Tick::Ask(vec!["us.zoom.xos"])
        );
    }

    #[test]
    fn disabled_setting_does_not_poll() {
        let (mut p, mut d) = (zoom_in_call(), Detector::default());
        for t in [0, 5_000, 10_000] {
            assert_eq!(
                tick(&PromptConfig::default(), &mut p, &mut d, t, false),
                Tick::Disabled
            );
        }
        assert_eq!(p.calls, 0);
    }

    #[test]
    fn unrelated_bundle_ids_are_discarded() {
        let mut p = Fake {
            running: vec!["com.example.recorder".into(), "us.zoom.xos".into()],
            capturing: vec!["com.example.recorder".into()],
            ..Fake::default()
        };
        let mut d = Detector::default();
        tick(&on(), &mut p, &mut d, 0, false);
        assert_eq!(
            tick(&on(), &mut p, &mut d, 10_000, false),
            Tick::Ask(vec![])
        );
        assert!(d.sessions.is_empty());
        assert_eq!(allowlisted("com.example.recorder"), None);
        assert_eq!(allowlisted("us.zoom.xosx"), None);
        assert_eq!(
            allowlisted("com.microsoft.teams2.helper"),
            Some("com.microsoft.teams2")
        );
    }

    #[test]
    fn capturing_app_must_also_be_running() {
        let mut p = Fake {
            capturing: vec!["us.zoom.xos".into()],
            ..Fake::default()
        };
        let mut d = Detector::default();
        tick(&on(), &mut p, &mut d, 0, false);
        assert_eq!(
            tick(&on(), &mut p, &mut d, 10_000, false),
            Tick::Ask(vec![])
        );
    }

    #[test]
    fn quiet_while_greta_records_or_dictates_and_for_never_ask() {
        let (mut p, mut d) = (zoom_in_call(), Detector::default());
        tick(&on(), &mut p, &mut d, 0, true);
        assert_eq!(tick(&on(), &mut p, &mut d, 10_000, true), Tick::Ask(vec![]));
        let never = PromptConfig {
            never_ask: vec!["us.zoom.xos".into()],
            ..on()
        };
        assert_eq!(
            tick(&never, &mut p, &mut d, 20_000, false),
            Tick::Ask(vec![])
        );
    }

    #[test]
    fn api_failure_reports_unavailable_without_guessing() {
        let mut p = Fake {
            fail: true,
            ..zoom_in_call()
        };
        let mut d = Detector::default();
        assert_eq!(tick(&on(), &mut p, &mut d, 0, false), Tick::Unavailable);
        assert_eq!(
            tick(&on(), &mut p, &mut d, 10_000, false),
            Tick::Unavailable
        );
    }

    #[test]
    fn notification_actions_never_start_recording() {
        // "Take notes" only opens the confirm panel; "Not now" only snoozes.
        assert_eq!(
            action_for(ACTION_TAKE, "greta.meeting.us.zoom.xos"),
            Action::Confirm("us.zoom.xos")
        );
        assert_eq!(
            action_for(ACTION_NOT_NOW, "greta.meeting.us.zoom.xos"),
            Action::Snooze("us.zoom.xos")
        );
        assert_eq!(
            action_for(ACTION_TAKE, "greta.meeting.com.example.x"),
            Action::Ignore
        );
        assert_eq!(
            action_for("other", "greta.meeting.us.zoom.xos"),
            Action::Ignore
        );
    }

    #[test]
    fn setting_defaults_off_and_loads_from_old_config() {
        let cfg: crate::config::Config = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.meeting_prompt, PromptConfig::default());
        assert!(!cfg.meeting_prompt.enabled && !cfg.meeting_prompt.in_app_prompt);
    }
}
