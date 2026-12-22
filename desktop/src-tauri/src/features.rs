//! Build flags for features that are kept in the code but hidden from the app.
//!
//! Each flag is one Cargo feature, off by default:
//!
//! | Cargo feature         | Const                 | Feature                                  |
//! |-----------------------|-----------------------|------------------------------------------|
//! | `personal-dictionary` | `PERSONAL_DICTIONARY` | DICTIONARY tab and its corrections        |
//! | `spoken-shortcuts`    | `SPOKEN_SHORTCUTS`    | SHORTCUTS (spoken) tab and its expansions |
//! | `meeting-notes`       | `MEETING_NOTES`       | MEETINGS tab, tray "Meeting Notes…",      |
//! |                       |                       | meeting prompt, system audio, summaries   |
//!
//! While a flag is off, neither menu shows the feature and it does nothing in
//! the background; its saved settings stay in the config file untouched.
//! Build with e.g. `cargo build --features meeting-notes` to bring one back.
use serde::Serialize;

pub(crate) const PERSONAL_DICTIONARY: bool = cfg!(feature = "personal-dictionary");
pub(crate) const SPOKEN_SHORTCUTS: bool = cfg!(feature = "spoken-shortcuts");
pub(crate) const MEETING_NOTES: bool = cfg!(feature = "meeting-notes");

/// The flags as the main window reads them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Features {
    pub personal_dictionary: bool,
    pub spoken_shortcuts: bool,
    pub meeting_notes: bool,
}

pub(crate) const BUILT: Features = Features {
    personal_dictionary: PERSONAL_DICTIONARY,
    spoken_shortcuts: SPOKEN_SHORTCUTS,
    meeting_notes: MEETING_NOTES,
};

impl Features {
    /// Whether the main window section `view` (as in `open-<view>` tray ids
    /// and `data-view` tabs) belongs to a feature that is on.
    pub(crate) fn view_enabled(self, view: &str) -> bool {
        match view {
            "meetings" => self.meeting_notes,
            "dictionary" => self.personal_dictionary,
            "spoken" => self.spoken_shortcuts,
            _ => true,
        }
    }
}

pub(crate) fn require_meeting_notes() -> Result<(), String> {
    if MEETING_NOTES {
        Ok(())
    } else {
        Err("Meeting notes are off in this build.".into())
    }
}

/// Which features this build includes, for the main window.
#[tauri::command]
pub(crate) fn app_features() -> Features {
    BUILT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_flag_follows_its_cargo_feature() {
        assert_eq!(PERSONAL_DICTIONARY, cfg!(feature = "personal-dictionary"));
        assert_eq!(SPOKEN_SHORTCUTS, cfg!(feature = "spoken-shortcuts"));
        assert_eq!(MEETING_NOTES, cfg!(feature = "meeting-notes"));
        assert_eq!(app_features(), BUILT);
        assert_eq!(require_meeting_notes().is_ok(), MEETING_NOTES);
    }

    #[test]
    fn hidden_views_follow_their_flags() {
        let off = Features {
            personal_dictionary: false,
            spoken_shortcuts: false,
            meeting_notes: false,
        };
        for view in ["meetings", "dictionary", "spoken"] {
            assert!(!off.view_enabled(view), "{view}");
        }
        for view in ["home", "history", "models", "settings"] {
            assert!(off.view_enabled(view), "{view}");
        }
        let only_meetings = Features {
            meeting_notes: true,
            ..off
        };
        assert!(only_meetings.view_enabled("meetings"));
        assert!(!only_meetings.view_enabled("dictionary"));
        let only_words = Features {
            personal_dictionary: true,
            spoken_shortcuts: true,
            ..off
        };
        assert!(only_words.view_enabled("dictionary"));
        assert!(only_words.view_enabled("spoken"));
        assert!(!only_words.view_enabled("meetings"));
    }

    #[test]
    fn menu_html_hides_feature_ui_until_the_flags_are_read() {
        // The window must not flash a hidden feature before boot.js applies
        // the flags: every feature-owned element starts out hidden.
        let html = include_str!("../../ui/menu.html");
        for tag in [
            r#"data-view="meetings" data-feature="meeting_notes" aria-selected="false" hidden>"#,
            r#"data-view="dictionary" data-feature="personal_dictionary" aria-selected="false" hidden>"#,
            r#"data-view="spoken" data-feature="spoken_shortcuts" aria-selected="false" hidden>"#,
            r#"data-kind="meeting" data-feature="meeting_notes" aria-pressed="false" hidden>"#,
            r#"<div id="summary-model" data-feature="meeting_notes" hidden>"#,
            r#"<div id="meeting-prompt-settings" data-feature="meeting_notes" hidden>"#,
        ] {
            assert!(html.contains(tag), "menu.html is missing {tag}");
        }
    }
}
