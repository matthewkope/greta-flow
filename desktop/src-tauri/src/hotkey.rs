//! Native shortcut registration and bare-modifier dispatch.
use crate::commands::{cancel_dictation, recover_dictation, retry_dictation};
use crate::dictation::{start_recording, stop_and_transcribe};
use crate::indicator::Phase;
use crate::locks::MutexExt;
use crate::tray::refresh_menu;
use crate::{bindings, config, AppState};
use core_graphics::event::{CGEventType, KeyCode};
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

const SHIFT: u64 = 1 << 17;
const ALT: u64 = 1 << 19;
const FN: u64 = 1 << 23;
const CTRL: u64 = 1 << 18;
const CMD: u64 = 1 << 20;

/// Bare modifier keys usable as push-to-talk hotkeys. Like Fn, macOS can't
/// register a lone modifier as a global shortcut, so these are watched by the
/// same low-level flagsChanged listener. Returns the CGEventFlags bit.
pub(crate) fn bare_modifier_flag(accel: &str) -> Option<u64> {
    match accel {
        "Fn" => Some(FN),       // kCGEventFlagMaskSecondaryFn
        "Ctrl" => Some(CTRL),   // kCGEventFlagMaskControl
        "Cmd" => Some(CMD),     // kCGEventFlagMaskCommand
        "Alt" => Some(ALT),     // kCGEventFlagMaskAlternate
        "Shift" => Some(SHIFT), // kCGEventFlagMaskShift
        _ => None,
    }
}

/// Maximum number of simultaneous push-to-talk shortcuts.
pub(crate) const MAX_SHORTCUTS: usize = 3;

pub(crate) fn register_binding(
    app: &AppHandle,
    shortcut: Shortcut,
    dispatch: bindings::Dispatch,
) -> Result<(), String> {
    let down = AtomicBool::new(false);
    app.global_shortcut()
        .on_shortcut(shortcut, move |app, shortcut, event| {
            let action = dispatch.action(shortcut);
            let mode = match action {
                Some(bindings::Action::Hold) => Some(Mode::Hold),
                Some(bindings::Action::Tap) => Some(Mode::Tap),
                _ => None,
            };
            if let Some(mode) = mode {
                if let Some(input) = key_edge(&down, event.state(), mode) {
                    handle_input(app, input);
                }
                return;
            }
            if event.state() != ShortcutState::Pressed {
                return;
            }
            match action {
                Some(bindings::Action::Cancel) => cancel_dictation(app.clone()),
                Some(bindings::Action::Retry) => {
                    if let Err(e) = retry_dictation(app.clone()) {
                        log::warn!("{e}");
                    }
                }
                Some(bindings::Action::Recover) => {
                    if let Some(text) = recover_dictation(app.clone()) {
                        let _ = app.run_on_main_thread(move || {
                            use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
                            use objc2_foundation::NSString;
                            let pb = NSPasteboard::generalPasteboard();
                            pb.clearContents();
                            unsafe {
                                pb.setString_forType(
                                    &NSString::from_str(&text),
                                    NSPasteboardTypeString,
                                );
                            }
                        });
                    }
                }
                _ => {}
            }
        })
        .map_err(|e| e.to_string())
}

/// Parse a single configuration snapshot before touching any registrations.
/// Native registration failures preserve the working dispatch table and flags.
pub(crate) fn install_shortcuts(
    app: &AppHandle,
    cfg: &config::Config,
    save: bool,
) -> Result<(), String> {
    let plan = bindings::Plan::validate(cfg)?;
    let state = app.state::<AppState>();
    let mut bindings = state.bindings.lock_recover();
    let dispatch = bindings.dispatch.clone();
    bindings.apply(
        &plan,
        |shortcut| register_binding(app, shortcut, dispatch.clone()),
        |shortcut| {
            app.global_shortcut()
                .unregister(shortcut)
                .map_err(|e| e.to_string())
        },
        || {
            if save {
                cfg.save_shortcuts(&config::config_path())
                    .map_err(|e| format!("Couldn’t save shortcuts: {e}"))?;
            }
            Ok(())
        },
    )?;
    drop(bindings);
    state.watched_flags.store(plan.watched, Ordering::SeqCst);
    state.tap_flag.store(plan.tap_flag, Ordering::SeqCst);
    let mut current = state.cfg.lock_recover();
    current.shortcuts = cfg.shortcuts.clone();
    current.tap_shortcut.clone_from(&cfg.tap_shortcut);
    current.cancel_shortcut = cfg.cancel_shortcut.clone();
    current.retry_shortcut = cfg.retry_shortcut.clone();
    current.recovery_shortcut = cfg.recovery_shortcut.clone();
    Ok(())
}

fn apply_shortcuts(app: &AppHandle, cfg: config::Config) -> Result<(), String> {
    install_shortcuts(app, &cfg, true)?;
    refresh_menu(app);
    Ok(())
}

pub(crate) fn add_shortcut(app: &AppHandle, accel: &str) -> Result<(), String> {
    let mut cfg = app.state::<AppState>().cfg.lock_recover().clone();
    if cfg.shortcuts.len() >= MAX_SHORTCUTS {
        return Err(format!(
            "You can have at most {MAX_SHORTCUTS} hold shortcuts"
        ));
    }
    cfg.shortcuts.push(accel.into());
    apply_shortcuts(app, cfg)
}

pub(crate) fn change_shortcut(app: &AppHandle, old: &str, new: &str) -> Result<(), String> {
    let mut cfg = app.state::<AppState>().cfg.lock_recover().clone();
    if cfg.tap_shortcut == old {
        cfg.tap_shortcut = new.into();
    } else if let Some(key) = cfg.shortcuts.iter_mut().find(|key| *key == old) {
        *key = new.into();
    } else {
        return Err("Shortcut changed. Reopen Settings and try again.".into());
    }
    apply_shortcuts(app, cfg)
}

/// Keep one hold key and the separate tap key at all times.
pub(crate) fn remove_shortcut(app: &AppHandle, accel: &str) {
    let mut cfg = app.state::<AppState>().cfg.lock_recover().clone();
    if cfg.shortcuts.len() <= 1 || cfg.tap_shortcut == accel {
        return;
    }
    cfg.shortcuts.retain(|a| a != accel);
    if let Err(e) = apply_shortcuts(app, cfg) {
        log::error!("remove shortcut: {e}");
    }
}

/// Start the bare-modifier listener, except in the compatibility paste
/// experiment build: it is accelerator-only, never opens the global
/// Fn/flagsChanged event tap and so never asks for Input Monitoring. Release
/// and test builds are unchanged.
pub(crate) fn spawn_fn_listener(app: AppHandle) {
    start_fn_listener(move || spawn_fn_tap(app));
}

fn start_fn_listener(start: impl FnOnce()) {
    if cfg!(feature = "compatpaste-build") {
        log::info!("compatibility paste experiment: accelerator-only, no Fn event tap");
        return;
    }
    start();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Hold,
    Tap,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Tap => "toggle",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Input {
    Press(Mode),
    Release(Mode),
    StopTap(u64),
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Decision {
    swallow: bool,
    input: Option<Input>,
}

// Track only the physical gesture we consumed. Its repeats and release
// can arrive well after transcription has begun, even after returning idle.
#[derive(Default)]
struct KeyFilter {
    flags: u64,
    swallowed_flags: u64,
    swallowed_keys: u128,
}

impl KeyFilter {
    fn filter(
        &mut self,
        event: CGEventType,
        code: u16,
        flags: u64,
        phase: Phase,
        (hold, tap): (u64, u64),
        repeat: bool,
    ) -> Decision {
        let mut result = Decision::default();
        let recording = match phase {
            Phase::Recording { id } => Some(id),
            _ => None,
        };
        let key = 1u128.checked_shl(code.into()).unwrap_or(0);
        match event {
            CGEventType::KeyUp => {
                result.swallow = self.swallowed_keys & key != 0;
                self.swallowed_keys &= !key;
            }
            CGEventType::KeyDown => {
                // A Cmd/Ctrl stop must not turn the next key in that chord
                // into an app command, a second shortcut, or a typed letter.
                if self.swallowed_keys & key != 0 || self.swallowed_flags & flags != 0 {
                    result.swallow = true;
                } else if !repeat && code == KeyCode::SPACE && recording.is_some() {
                    result.swallow = true;
                    result.input = recording.map(Input::StopTap);
                }
                if result.swallow {
                    self.swallowed_keys |= key;
                }
            }
            CGEventType::FlagsChanged => {
                let changed = self.flags ^ flags;
                self.flags = flags;
                // A second modifier pressed during a consumed chord must
                // not expose the first modifier or trigger a new recording.
                if self.swallowed_flags != 0 {
                    self.swallowed_flags &= flags;
                    result.swallow = true;
                    return result;
                }
                let stop = changed & flags & (tap | CTRL | CMD);
                if stop != 0 && recording.is_some() {
                    self.swallowed_flags |= stop;
                    result.swallow = true;
                    result.input = recording.map(Input::StopTap);
                } else if changed & (hold | tap) != 0 {
                    let mode = if changed & tap != 0 {
                        Mode::Tap
                    } else {
                        Mode::Hold
                    };
                    result.input = Some(if changed & flags & (hold | tap) != 0 {
                        Input::Press(mode)
                    } else {
                        Input::Release(mode)
                    });
                }
            }
            _ => {}
        }
        result
    }
}

// Active session tap. No layout lookup, device work, or AppKit calls in
// the callback. A queued stop belongs only to the session observed here.
fn spawn_fn_tap(app: AppHandle) {
    use core_foundation::runloop::{kCFRunLoopCommonModes, CFRunLoop};
    use core_graphics::event::{
        CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CallbackResult,
        EventField,
    };
    use std::cell::RefCell;

    std::thread::spawn(move || {
        let filter = RefCell::new(KeyFilter::default());
        let run_loop = CFRunLoop::get_current();
        let tap = CGEventTap::new(
            CGEventTapLocation::Session,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::Default,
            vec![
                CGEventType::FlagsChanged,
                CGEventType::KeyDown,
                CGEventType::KeyUp,
            ],
            move |_proxy, kind, event| {
                if matches!(
                    kind,
                    CGEventType::TapDisabledByTimeout | CGEventType::TapDisabledByUserInput
                ) {
                    *filter.borrow_mut() = KeyFilter::default();
                    CFRunLoop::get_current().stop();
                    return CallbackResult::Keep;
                }
                let state = app.state::<AppState>();
                let phase = *state.phase.lock_recover();
                let code = event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
                let mut filter = filter.borrow_mut();
                // A missing key-up (e.g. sleep) must never capture a later,
                // unrelated keypress. Only auto-repeat continues a gesture.
                let repeat =
                    event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0;
                if matches!(kind, CGEventType::KeyDown) && !repeat {
                    filter.swallowed_keys &= !1u128.checked_shl(code.into()).unwrap_or(0);
                }
                let decision = filter.filter(
                    kind,
                    code,
                    event.get_flags().bits(),
                    phase,
                    (
                        state.watched_flags.load(Ordering::SeqCst),
                        state.tap_flag.load(Ordering::SeqCst),
                    ),
                    repeat,
                );
                drop(filter);
                if let Some(input) = decision.input {
                    let handle = app.clone();
                    let _ = app.run_on_main_thread(move || handle_input(&handle, input));
                }
                if decision.swallow {
                    CallbackResult::Drop
                } else {
                    CallbackResult::Keep
                }
            },
        );
        let Ok(tap) = tap else {
            log::error!(
                "couldn't create keyboard event tap (check Accessibility and Input Monitoring)"
            );
            return;
        };
        let Ok(source) = tap.mach_port().create_runloop_source(0) else {
            log::error!("couldn't create run loop source for the keyboard tap");
            return;
        };
        unsafe {
            run_loop.add_source(&source, kCFRunLoopCommonModes);
        }
        loop {
            tap.enable();
            CFRunLoop::run_current();
        }
    });
}

// Each accelerator has its own latch. flagsChanged already emits edges.
fn key_edge(down: &AtomicBool, event: ShortcutState, mode: Mode) -> Option<Input> {
    let pressed = event == ShortcutState::Pressed;
    (down.swap(pressed, Ordering::Relaxed) != pressed).then_some(if pressed {
        Input::Press(mode)
    } else {
        Input::Release(mode)
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Start(Mode),
    Stop,
    Ignore,
}

fn decide(phase: Phase, input: Input) -> Action {
    match (phase, input) {
        (Phase::Idle, Input::Press(mode)) => Action::Start(mode),
        (Phase::Hold, Input::Release(Mode::Hold))
        | (Phase::Recording { .. }, Input::Press(Mode::Tap)) => Action::Stop,
        (Phase::Recording { id }, Input::StopTap(expected)) if id == expected => Action::Stop,
        _ => Action::Ignore,
    }
}

pub(crate) fn handle_input(app: &AppHandle, input: Input) {
    let phase = *app.state::<AppState>().phase.lock_recover();
    match decide(phase, input) {
        Action::Start(mode) => {
            // A modifier pressed while assigning a new chord is input for
            // the shortcut recorder, not a new microphone session.
            if !app
                .get_webview_window("hotkey")
                .is_some_and(|window| window.is_focused().unwrap_or(false))
            {
                start_recording(app, mode);
            }
        }
        Action::Stop => stop_and_transcribe(app, phase),
        Action::Ignore => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::*;
    use Input::*;

    #[test]
    fn tap_starts_once_ignores_release_and_stops_on_next_press() {
        let down = AtomicBool::new(false);
        let edge = |event| key_edge(&down, event, Mode::Tap);
        assert_eq!(
            decide(Phase::Idle, edge(ShortcutState::Pressed).unwrap()),
            Start(Mode::Tap)
        );
        let recording = Phase::started(5, "toggle");
        assert_eq!(edge(ShortcutState::Pressed), None);
        assert_eq!(
            decide(recording, edge(ShortcutState::Released).unwrap()),
            Ignore
        );
        assert_eq!(
            decide(recording, edge(ShortcutState::Pressed).unwrap()),
            Stop
        );
        assert_eq!(edge(ShortcutState::Pressed), None);
        for input in [
            Press(Mode::Tap),
            Release(Mode::Tap),
            Press(Mode::Hold),
            Release(Mode::Hold),
            StopTap(5),
        ] {
            assert_eq!(decide(Phase::Transcribing { id: 5 }, input), Ignore);
        }
    }

    #[test]
    fn click_only_stops_its_own_tap_session() {
        assert_eq!(decide(Phase::Idle, StopTap(1)), Ignore);
        assert_eq!(decide(Phase::started(1, "toggle"), StopTap(1)), Stop);
        assert_eq!(decide(Phase::started(2, "toggle"), StopTap(1)), Ignore);
    }

    #[test]
    fn hold_starts_on_press_and_only_stops_on_release() {
        assert_eq!(decide(Phase::Idle, Press(Mode::Hold)), Start(Mode::Hold));
        let hold = Phase::started(3, "hold");
        assert_eq!(decide(hold, Press(Mode::Hold)), Ignore);
        assert_eq!(decide(hold, StopTap(3)), Ignore);
        assert_eq!(decide(hold, Release(Mode::Hold)), Stop);
        assert_eq!(decide(Phase::Idle, Release(Mode::Hold)), Ignore);
    }

    #[test]
    fn simultaneous_modes_ignore_the_other_bindings_edges() {
        let hold = Phase::started(1, Mode::Hold.as_str());
        let tap = Phase::started(2, Mode::Tap.as_str());
        assert_eq!(hold, Phase::Hold);
        assert_eq!(tap, Phase::Recording { id: 2 });
        for input in [Press(Mode::Tap), Release(Mode::Tap)] {
            assert_eq!(decide(hold, input), Ignore);
        }
        for input in [Press(Mode::Hold), Release(Mode::Hold)] {
            assert_eq!(decide(tap, input), Ignore);
        }
    }

    #[test]
    fn space_shortcut_repeat_does_not_stop_the_session_it_started() {
        use CGEventType::*;
        let mut filter = KeyFilter::default();
        let mut space = |event, phase, repeat| {
            filter.filter(event, KeyCode::SPACE, 0, phase, (CTRL, 0), repeat)
        };
        let tap = Phase::Recording { id: 7 };
        assert_eq!(space(KeyDown, Phase::Idle, false), Decision::default());
        assert_eq!(space(KeyDown, tap, true), Decision::default());
        assert_eq!(space(KeyUp, tap, false), Decision::default());
        assert_eq!(
            space(KeyDown, tap, false),
            Decision {
                swallow: true,
                input: Some(Input::StopTap(7))
            }
        );
        assert_eq!(
            space(KeyDown, tap, true),
            Decision {
                swallow: true,
                input: None
            }
        );
    }

    #[test]
    fn tap_space_stop_swallows_repeats_and_key_up_but_no_further_typing() {
        use CGEventType::*;
        let mut filter = KeyFilter::default();
        let mut space =
            |event, phase| filter.filter(event, KeyCode::SPACE, 0, phase, (CTRL, 0), false);
        let tap = Phase::Recording { id: 7 };
        let stop = space(KeyDown, tap);
        assert!(stop.swallow);
        assert_eq!(decide(tap, stop.input.unwrap()), Stop);
        assert_eq!(
            decide(Phase::Recording { id: 8 }, stop.input.unwrap()),
            Ignore
        );
        for phase in [tap, Phase::Transcribing { id: 7 }, Phase::Idle] {
            assert_eq!(
                space(KeyDown, phase),
                Decision {
                    swallow: true,
                    input: None
                }
            );
        }
        assert!(space(KeyUp, Phase::Idle).swallow);
        for phase in [Phase::Idle, Phase::Hold, Phase::Transcribing { id: 8 }] {
            assert_eq!(space(KeyDown, phase), Decision::default());
            assert_eq!(space(KeyUp, phase), Decision::default());
        }
    }

    #[test]
    fn tap_stop_beats_bare_hold_and_consumes_the_entire_modifier_chord() {
        use CGEventType::*;
        for (flag, code) in [
            (CMD, KeyCode::COMMAND),
            (CTRL, KeyCode::CONTROL),
            (CMD, KeyCode::RIGHT_COMMAND),
            (CTRL, KeyCode::RIGHT_CONTROL),
        ] {
            let mut filter = KeyFilter::default();
            let mut send = |event, code, flags, phase| {
                filter.filter(event, code, flags, phase, (CTRL, 0), false)
            };
            let tap = Phase::Recording { id: 9 };
            let stop = send(FlagsChanged, code, flag, tap);
            assert!(stop.swallow);
            assert_eq!(decide(tap, stop.input.unwrap()), Stop);
            let busy = Phase::Transcribing { id: 9 };
            let consumed = Decision {
                swallow: true,
                input: None,
            };
            assert_eq!(
                send(FlagsChanged, KeyCode::SHIFT, flag | SHIFT, busy),
                consumed
            );
            assert_eq!(send(FlagsChanged, KeyCode::SHIFT, flag, busy), consumed);
            assert_eq!(send(KeyDown, KeyCode::ANSI_C, flag, busy), consumed);
            assert_eq!(send(FlagsChanged, code, 0, busy), consumed);
            assert_eq!(send(KeyUp, KeyCode::ANSI_C, 0, Phase::Idle), consumed);
            for phase in [Phase::Idle, Phase::Hold, busy] {
                let down = send(FlagsChanged, code, flag, phase);
                assert!(!down.swallow);
                assert_eq!(down.input, (flag == CTRL).then_some(Press(Mode::Hold)));
                assert!(!send(KeyDown, KeyCode::ANSI_C, flag, phase).swallow);
                assert!(!send(KeyUp, KeyCode::ANSI_C, flag, phase).swallow);
                let up = send(FlagsChanged, code, 0, phase);
                assert!(!up.swallow);
                assert_eq!(up.input, (flag == CTRL).then_some(Release(Mode::Hold)));
            }
        }
    }

    #[test]
    fn bare_tap_starts_then_swallows_only_its_stopping_press_and_release() {
        use CGEventType::*;
        let mut filter = KeyFilter::default();
        let f = bare_modifier_flag("Fn").unwrap();
        let tap = Phase::Recording { id: 7 };
        let mut send = |flags, phase| {
            filter.filter(
                FlagsChanged,
                KeyCode::FUNCTION,
                flags,
                phase,
                (CTRL, f),
                false,
            )
        };
        assert_eq!(
            send(f, Phase::Idle),
            Decision {
                swallow: false,
                input: Some(Press(Mode::Tap))
            }
        );
        assert_eq!(
            send(0, tap),
            Decision {
                swallow: false,
                input: Some(Release(Mode::Tap))
            }
        );
        assert_eq!(
            send(f, tap),
            Decision {
                swallow: true,
                input: Some(StopTap(7))
            }
        );
        assert_eq!(
            send(0, Phase::Idle),
            Decision {
                swallow: true,
                input: None
            }
        );
    }

    #[test]
    fn only_the_experiment_build_skips_the_fn_event_tap() {
        // The experiment is accelerator-only; release and test builds keep
        // the Fn listener (and its Input Monitoring use) unchanged.
        let starts = std::cell::Cell::new(0);
        super::start_fn_listener(|| starts.set(starts.get() + 1));
        #[cfg(feature = "compatpaste-build")]
        assert_eq!(starts.get(), 0);
        #[cfg(not(feature = "compatpaste-build"))]
        assert_eq!(starts.get(), 1);
    }
}
