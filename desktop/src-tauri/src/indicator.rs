//! Tap-session controls. Only a normalized level and session identity cross
//! the indicator boundary, never audio, destination details, or text.
use crate::{locks::MutexExt, AppState};
use objc2::{rc::Retained, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSFloatingWindowLevel, NSPanel, NSScreen, NSWindow,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "lowercase")]
pub(crate) enum Phase {
    #[default]
    Idle,
    Hold,
    Recording {
        id: u64,
    },
    Transcribing {
        id: u64,
    },
}

impl Phase {
    pub fn recording(self) -> bool {
        matches!(self, Self::Hold | Self::Recording { .. })
    }

    fn visible(self, enabled: bool) -> Self {
        if !enabled || self == Self::Hold {
            Self::Idle
        } else {
            self
        }
    }

    pub fn started(id: u64, mode: &str) -> Self {
        if mode == "hold" {
            Self::Hold
        } else {
            Self::Recording { id }
        }
    }
}

impl AppState {
    pub fn is_recording(&self) -> bool {
        self.phase.lock_recover().recording()
    }
}

// NonactivatingPanel prevents app activation, but a control can still ask
// for keyboard focus on click. The indicator never accepts keyboard input.
objc2::define_class!(
    // SAFETY: An NSPanel subclass with no ivars, used only on the main thread.
    #[unsafe(super(NSPanel))]
    #[name = "GretaFlowRecordingPanel"]
    struct RecordingPanel;

    impl RecordingPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool { false }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main(&self) -> bool { false }
    }
);

thread_local! {
    static PANEL: std::cell::OnceCell<Retained<RecordingPanel>> = const { std::cell::OnceCell::new() };
}

/// Host the preloaded, hidden indicator webview in a non-activating panel.
/// The view supplies its own frame and content. A normal Tauri show() can
/// activate the app, which would invalidate the captured insertion target.
pub(crate) fn initialize(app: &AppHandle) -> tauri::Result<()> {
    let window = tauri::WebviewWindowBuilder::new(
        app,
        "indicator",
        tauri::WebviewUrl::App("indicator.html".into()),
    )
    .inner_size(184., 44.)
    .visible(false)
    .focused(false)
    .accept_first_mouse(true)
    .decorations(false)
    .resizable(false)
    .transparent(true)
    .build()?;
    let Some(mtm) = MainThreadMarker::new() else {
        return Ok(());
    };
    // SAFETY: setup runs on the main thread and the Tauri window is alive
    // throughout this call. The panel retains the content view on transfer.
    let host = unsafe { &*window.ns_window()?.cast::<NSWindow>() };
    let Some(view) = host.contentView() else {
        return Ok(());
    };
    // SAFETY: Use NSPanel's designated initializer and inherited signature.
    let panel: Retained<RecordingPanel> = unsafe {
        objc2::msg_send![
            RecordingPanel::alloc(mtm),
            initWithContentRect: host.frame(),
            styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            backing: NSBackingStoreType::Buffered,
            defer: false,
        ]
    };
    panel.setFloatingPanel(true);
    panel.setLevel(NSFloatingWindowLevel);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    panel.setOpaque(host.isOpaque());
    panel.setBackgroundColor(Some(&host.backgroundColor()));
    host.setContentView(None);
    panel.setContentView(Some(&view));
    PANEL.with(|slot| {
        let _ = slot.set(panel);
    });
    Ok(())
}

/// Send immediately on transitions. Read the latest phase on the main thread
/// so a queued start cannot reopen an indicator following cancellation.
pub(crate) fn publish(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let phase = indicator_state(handle.clone());
        let _ = handle.emit_to("indicator", "dictation-phase", phase);
        PANEL.with(|slot| {
            if let Some(panel) = slot.get() {
                match phase {
                    Phase::Recording { .. } => {
                        if let Some(screen) = NSScreen::mainScreen(panel.mtm()) {
                            let frame = screen.visibleFrame();
                            let mut origin = frame.origin;
                            origin.x += (frame.size.width - panel.frame().size.width) / 2.;
                            origin.y += 24.;
                            panel.setFrameOrigin(origin);
                        }
                        panel.orderFrontRegardless();
                    }
                    Phase::Idle | Phase::Hold => panel.orderOut(None),
                    Phase::Transcribing { .. } => {}
                }
            }
        });
    });
}

#[tauri::command]
pub(crate) fn indicator_state(app: AppHandle) -> Phase {
    let state = app.state::<AppState>();
    let phase = *state.phase.lock_recover();
    let enabled = state.cfg.lock_recover().show_recording_indicator;
    phase.visible(enabled)
}

#[tauri::command]
pub(crate) fn indicator_level(app: AppHandle, id: u64) -> f32 {
    let state = app.state::<AppState>();
    if *state.phase.lock_recover() == (Phase::Recording { id }) {
        state.recorder.take_level()
    } else {
        0.
    }
}

#[tauri::command]
pub(crate) fn indicator_stop(app: AppHandle, id: u64) {
    crate::hotkey::handle_input(&app, crate::hotkey::Input::StopTap(id));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_the_panel_hides_both_tap_phases_without_changing_recording_state() {
        for phase in [Phase::Recording { id: 1 }, Phase::Transcribing { id: 1 }] {
            assert_eq!(phase.visible(false), Phase::Idle);
            assert_eq!(phase.visible(true), phase);
        }
        assert_eq!(Phase::Hold.visible(true), Phase::Idle);
        assert_eq!(Phase::Hold.visible(false), Phase::Idle);
        assert!(Phase::Hold.recording());
    }
}
