//! Onboarding practice delivery. Greta never inserts into its own windows
//! through Accessibility, keystrokes or the clipboard (capture refuses its own
//! process). The setup window's practice step is the one in-app destination:
//! while that step is armed and the setup window is focused at key-down, the
//! transcript is sent to it as an app event. Nothing else changes.
use crate::inject::{InternalSink, Target};
use crate::locks::MutexExt;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

/// Event the setup page listens for; the payload is the transcript only.
pub(crate) const PRACTICE_EVENT: &str = "setup-practice-text";
const SETUP_WINDOW: &str = "setup";

/// Arming state. Every arm issues a new token, so a session captured for an
/// earlier visit to the practice step can never deliver into a later one.
#[derive(Default, Debug)]
pub(crate) struct Practice {
    next: u64,
    armed: Option<u64>,
}

impl Practice {
    pub(crate) fn arm(&mut self) -> u64 {
        self.next += 1;
        self.armed = Some(self.next);
        self.next
    }
    pub(crate) fn disarm(&mut self) {
        self.armed = None;
    }
    /// Token for a dictation starting now, only when the step is armed and
    /// its window is the focused one.
    pub(crate) fn capture(&self, setup_focused: bool) -> Option<u64> {
        self.armed.filter(|_| setup_focused)
    }
    /// A captured token still delivers only to the same armed, focused step.
    pub(crate) fn still_valid(&self, token: u64, setup_focused: bool) -> Result<(), String> {
        if self.armed != Some(token) {
            return Err("Setup practice step changed; transcript retained for recovery".into());
        }
        if !setup_focused {
            return Err(
                "Setup window is no longer focused; transcript retained for recovery".into(),
            );
        }
        Ok(())
    }
}

static STATE: Mutex<Practice> = Mutex::new(Practice {
    next: 0,
    armed: None,
});

/// Called by the setup page when the practice step is shown (`true`) or left (`false`).
#[tauri::command]
pub(crate) fn setup_practice_armed(armed: bool) {
    let mut state = STATE.lock_recover();
    if armed {
        state.arm();
    } else {
        state.disarm();
    }
}

fn setup_focused(app: &AppHandle) -> bool {
    app.get_webview_window(SETUP_WINDOW)
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false)
}

/// On the main thread at key-down: the practice destination, if this
/// dictation is for the armed, focused setup practice step.
pub(crate) fn capture(app: &AppHandle) -> Option<Target> {
    let token = STATE.lock_recover().capture(setup_focused(app))?;
    Some(Target::internal(Arc::new(Sink {
        app: app.clone(),
        token,
    })))
}

struct Sink {
    app: AppHandle,
    token: u64,
}

impl InternalSink for Sink {
    fn validate(&self) -> Result<(), String> {
        STATE
            .lock_recover()
            .still_valid(self.token, setup_focused(&self.app))
    }
    fn deliver(&self, text: &str) -> Result<(), String> {
        self.app
            .emit_to(SETUP_WINDOW, PRACTICE_EVENT, text)
            .map_err(|e| format!("Setup practice delivery failed: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_armed_focused_practice_step_is_captured() {
        let mut p = Practice::default();
        assert_eq!(p.capture(true), None, "not armed");
        let token = p.arm();
        assert_eq!(p.capture(false), None, "setup window not focused");
        assert_eq!(p.capture(true), Some(token));
        p.disarm();
        assert_eq!(p.capture(true), None, "left the step");
    }

    #[test]
    fn stale_or_unfocused_practice_sessions_never_deliver() {
        let mut p = Practice::default();
        let token = p.arm();
        assert!(p.still_valid(token, true).is_ok());
        assert!(p.still_valid(token, false).is_err(), "focus moved away");
        let again = p.arm(); // left and re-entered the step
        assert_ne!(again, token);
        assert!(p.still_valid(token, true).is_err(), "earlier visit");
        assert!(p.still_valid(again, true).is_ok());
        p.disarm();
        assert!(
            p.still_valid(again, true).is_err(),
            "step left or window closed"
        );
    }

    #[test]
    fn setup_page_is_wired_to_the_practice_command_and_event() {
        let page = include_str!("../../ui/setup.js");
        assert!(page.contains(&format!("listen(\"{PRACTICE_EVENT}\"")));
        assert!(page.contains("invoke(\"setup_practice_armed\", { armed: true })"));
        assert!(page.contains("invoke(\"setup_practice_armed\", { armed: false })"));
    }
}
