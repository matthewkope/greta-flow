//! Tauri commands for the personal dictionary and spoken shortcuts panel.
//!
//! Both features are behind build flags (`dictionary::PERSONAL_DICTIONARY`,
//! `dictionary::SPOKEN_SHORTCUTS`). A list whose feature is off can't be
//! changed here; its saved entries are kept as they are in the config file.
use crate::dictionary::{self, DictionaryEntry, SpokenShortcut};
use crate::locks::MutexExt;
use crate::{config, AppState};
use serde::Serialize;
use tauri::{AppHandle, Manager};

#[derive(Serialize)]
pub(crate) struct PersonalState {
    dictionary: Vec<DictionaryEntry>,
    spoken_shortcuts: Vec<SpokenShortcut>,
}

const UNAVAILABLE: &str = "Personal dictionary and spoken shortcuts are off in this build.";

fn require_enabled() -> Result<(), String> {
    if dictionary::PERSONAL_DICTIONARY || dictionary::SPOKEN_SHORTCUTS {
        Ok(())
    } else {
        Err(UNAVAILABLE.into())
    }
}

#[tauri::command]
pub(crate) fn dictionary_state(app: AppHandle) -> Result<PersonalState, String> {
    require_enabled()?;
    let cfg = app.state::<AppState>().cfg.lock_recover().clone();
    Ok(PersonalState {
        dictionary: cfg.dictionary,
        spoken_shortcuts: cfg.spoken_shortcuts,
    })
}

/// Validate and persist both lists. Applies to the next dictation; existing
/// history records are never rewritten.
#[tauri::command]
pub(crate) fn dictionary_save(
    app: AppHandle,
    dictionary: Vec<DictionaryEntry>,
    spoken_shortcuts: Vec<SpokenShortcut>,
) -> Result<PersonalState, String> {
    require_enabled()?;
    let state = app.state::<AppState>();
    let mut live = state.cfg.lock_recover();
    // Start from the file so settings edited elsewhere are not overwritten,
    // and never replace a file that exists but can't be parsed.
    let mut cfg = match std::fs::read_to_string(config::config_path()) {
        Ok(text) => serde_json::from_str::<config::Config>(&text).map_err(|e| {
            format!("Settings file couldn't be read ({e}); fix it and reload settings first.")
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => live.clone(),
        Err(e) => return Err(format!("Couldn't read settings: {e}")),
    };
    // A hidden feature's list stays exactly as saved.
    let dictionary = if dictionary::PERSONAL_DICTIONARY {
        dictionary
    } else {
        cfg.dictionary.clone()
    };
    let spoken_shortcuts = if dictionary::SPOKEN_SHORTCUTS {
        spoken_shortcuts
    } else {
        cfg.spoken_shortcuts.clone()
    };
    let personal = dictionary::validate(dictionary, spoken_shortcuts)?;
    cfg.dictionary = personal.dictionary.clone();
    cfg.spoken_shortcuts = personal.shortcuts.clone();
    cfg.try_save()
        .map_err(|e| format!("Couldn't save settings: {e}"))?;
    live.dictionary = personal.dictionary.clone();
    live.spoken_shortcuts = personal.shortcuts.clone();
    log::info!(
        "personal dictionary saved: {} entries, {} shortcuts",
        personal.dictionary.len(),
        personal.shortcuts.len()
    );
    Ok(PersonalState {
        dictionary: personal.dictionary,
        spoken_shortcuts: personal.shortcuts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_refuse_unless_a_personal_feature_is_built_in() {
        assert_eq!(
            dictionary::PERSONAL_DICTIONARY,
            cfg!(feature = "personal-dictionary")
        );
        assert_eq!(
            dictionary::SPOKEN_SHORTCUTS,
            cfg!(feature = "spoken-shortcuts")
        );
        assert_eq!(
            require_enabled().is_ok(),
            dictionary::PERSONAL_DICTIONARY || dictionary::SPOKEN_SHORTCUTS
        );
    }

    #[test]
    fn words_section_is_hidden_until_the_build_enables_it() {
        // The pop-up menu must not flash WORDS before menu.js applies the flags.
        let html = include_str!("../../ui/menu.html");
        for tag in [
            r#"<div id="words" hidden>"#,
            r#"id="open-dictionary" data-view="dictionary" hidden>"#,
            r#"id="open-spoken" data-view="spoken" hidden>"#,
        ] {
            assert!(html.contains(tag), "menu.html is missing {tag}");
        }
        let js = include_str!("../../ui/menu.js");
        assert!(js.contains("s.personal_dictionary"));
        assert!(js.contains("s.spoken_shortcuts"));
    }
}
