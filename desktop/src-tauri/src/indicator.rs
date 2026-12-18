//! Tap-session controls. Only a normalized level and session identity cross
//! the indicator boundary, never audio, destination details, or text.
use crate::{locks::MutexExt, AppState};
use objc2::{rc::Retained, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSFloatingWindowLevel, NSPanel, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask,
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

thread_local! {
    static PANEL: std::cell::OnceCell<Retained<NSPanel>> = const { std::cell::OnceCell::new() };
}

/// Host the preloaded, hidden indicator webview in a non-activating panel.
/// The view supplies its own frame and content. A normal Tauri show() can
/// activate the app, which would invalidate the captured insertion target.
pub(crate) fn initialize(app: &AppHandle) -> tauri::Result<()> {
    let Some(window) = app.get_webview_window("indicator") else {
        return Ok(());
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return Ok(());
    };
    // SAFETY: setup runs on the main thread and the Tauri window is alive
    // throughout this call. The panel retains the content view on transfer.
    let host = unsafe { &*window.ns_window()?.cast::<NSWindow>() };
    let Some(view) = host.contentView() else {
        return Ok(());
    };
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
        NSPanel::alloc(mtm),
        host.frame(),
        NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
        NSBackingStoreType::Buffered,
        false,
    );
    if let Some(screen) = host.screen() {
        let mut origin = host.frame().origin;
        origin.y = screen.visibleFrame().origin.y + 24.;
        panel.setFrameOrigin(origin);
    }
    panel.setFloatingPanel(true);
    panel.setLevel(NSFloatingWindowLevel);
    panel.setBecomesKeyOnlyIfNeeded(true);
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
                    Phase::Recording { .. } => panel.orderFrontRegardless(),
                    Phase::Idle | Phase::Hold => panel.orderOut(None),
                    Phase::Transcribing { .. } => {}
                }
            }
        });
    });
}

#[tauri::command]
pub(crate) fn indicator_state(app: AppHandle) -> Phase {
    let phase = *app.state::<AppState>().phase.lock_recover();
    match phase {
        Phase::Hold => Phase::Idle,
        other => other,
    }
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
    crate::hotkey::handle_input(&app, crate::hotkey::Input::Click(id));
}
