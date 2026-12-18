//! Tauri commands for the personal dictionary and spoken shortcuts panel.
//!
//! Each list is behind its own build flag (`features::PERSONAL_DICTIONARY`,
//! `features::SPOKEN_SHORTCUTS`). A hidden list is neither shown nor changed
//! here: saving the other list keeps it exactly as it is in the config file.
use crate::dictionary::{self, DictionaryEntry, SpokenShortcut};
use crate::features::{self, Features};
use crate::locks::MutexExt;
use crate::{config, AppState};
use serde::Serialize;
use tauri::{AppHandle, Manager};

#[derive(Debug, PartialEq, Serialize)]
pub(crate) struct PersonalState {
    dictionary: Vec<DictionaryEntry>,
    spoken_shortcuts: Vec<SpokenShortcut>,
}

fn require_enabled(features: Features) -> Result<(), String> {
    if features.personal_dictionary || features.spoken_shortcuts {
        Ok(())
    } else {
        Err("Personal dictionary and spoken shortcuts are off in this build.".into())
    }
}

/// What the panel may see: hidden lists are left out.
fn visible(cfg: &config::Config, features: Features) -> PersonalState {
    PersonalState {
        dictionary: if features.personal_dictionary {
            cfg.dictionary.clone()
        } else {
            Vec::new()
        },
        spoken_shortcuts: if features.spoken_shortcuts {
            cfg.spoken_shortcuts.clone()
        } else {
            Vec::new()
        },
    }
}

/// Validate the enabled lists from the panel and put them into `cfg`. A
/// hidden list is not validated, normalized or rewritten: whatever the panel
/// sent for it is ignored and `cfg` keeps its saved entries.
fn apply(
    cfg: &mut config::Config,
    features: Features,
    dictionary: Vec<DictionaryEntry>,
    spoken_shortcuts: Vec<SpokenShortcut>,
) -> Result<(), String> {
    require_enabled(features)?;
    let personal = dictionary::validate(
        if features.personal_dictionary {
            dictionary
        } else {
            Vec::new()
        },
        if features.spoken_shortcuts {
            spoken_shortcuts
        } else {
            Vec::new()
        },
    )?;
    if features.personal_dictionary {
        cfg.dictionary = personal.dictionary;
    }
    if features.spoken_shortcuts {
        cfg.spoken_shortcuts = personal.shortcuts;
    }
    Ok(())
}

#[tauri::command]
pub(crate) fn dictionary_state(app: AppHandle) -> Result<PersonalState, String> {
    require_enabled(features::BUILT)?;
    let state = app.state::<AppState>();
    let cfg = state.cfg.lock_recover();
    Ok(visible(&cfg, features::BUILT))
}

/// Validate and persist the enabled lists. Applies to the next dictation;
/// existing history records are never rewritten.
#[tauri::command]
pub(crate) fn dictionary_save(
    app: AppHandle,
    dictionary: Vec<DictionaryEntry>,
    spoken_shortcuts: Vec<SpokenShortcut>,
) -> Result<PersonalState, String> {
    require_enabled(features::BUILT)?;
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
    apply(&mut cfg, features::BUILT, dictionary, spoken_shortcuts)?;
    cfg.try_save()
        .map_err(|e| format!("Couldn't save settings: {e}"))?;
    live.dictionary = cfg.dictionary.clone();
    live.spoken_shortcuts = cfg.spoken_shortcuts.clone();
    let shown = visible(&cfg, features::BUILT);
    log::info!(
        "personal dictionary saved: {} entries, {} shortcuts",
        shown.dictionary.len(),
        shown.spoken_shortcuts.len()
    );
    Ok(shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DICTIONARY_ONLY: Features = Features {
        personal_dictionary: true,
        spoken_shortcuts: false,
        meeting_notes: false,
    };
    const SPOKEN_ONLY: Features = Features {
        personal_dictionary: false,
        spoken_shortcuts: true,
        meeting_notes: false,
    };
    const BOTH: Features = Features {
        personal_dictionary: true,
        spoken_shortcuts: true,
        meeting_notes: false,
    };
    const NONE: Features = Features {
        personal_dictionary: false,
        spoken_shortcuts: false,
        meeting_notes: false,
    };

    fn entry(canonical: &str, variants: &[&str]) -> DictionaryEntry {
        DictionaryEntry {
            canonical: canonical.into(),
            variants: variants.iter().map(|v| v.to_string()).collect(),
            enabled: true,
        }
    }

    fn shortcut(phrase: &str, text: &str) -> SpokenShortcut {
        SpokenShortcut {
            phrase: phrase.into(),
            text: text.into(),
            enabled: true,
        }
    }

    /// A saved config whose lists are not in normalized form (extra spaces,
    /// mixed case) and whose triggers conflict across the two lists.
    fn saved() -> config::Config {
        config::Config {
            dictionary: vec![entry("  Dana  Kope ", &["  My   Site ", "dana cope"])],
            spoken_shortcuts: vec![
                shortcut("  My  Site  ", " https://example.com "),
                shortcut("   ", "invalid but saved"),
            ],
            ..config::Config::default()
        }
    }

    #[test]
    fn dictionary_only_save_leaves_saved_spoken_shortcuts_untouched() {
        let mut cfg = saved();
        let before = cfg.spoken_shortcuts.clone();
        // The new dictionary uses "my site", which the hidden (enabled)
        // shortcut also claims: not a conflict while shortcuts are hidden.
        apply(
            &mut cfg,
            DICTIONARY_ONLY,
            vec![entry(" Greta ", &["  my site  "])],
            vec![shortcut("anything", "ignored")],
        )
        .unwrap();
        assert_eq!(cfg.spoken_shortcuts, before);
        assert_eq!(cfg.dictionary, vec![entry("Greta", &["my site"])]);
    }

    #[test]
    fn spoken_only_save_leaves_saved_dictionary_untouched() {
        let mut cfg = saved();
        let before = cfg.dictionary.clone();
        apply(
            &mut cfg,
            SPOKEN_ONLY,
            vec![entry("", &[])],
            vec![shortcut("  Dana   Cope ", "Dana")],
        )
        .unwrap();
        assert_eq!(cfg.dictionary, before);
        assert_eq!(cfg.spoken_shortcuts, vec![shortcut("Dana Cope", "Dana")]);
    }

    #[test]
    fn enabled_list_is_still_validated_alone() {
        let mut cfg = saved();
        let before = cfg.clone();
        assert!(apply(&mut cfg, DICTIONARY_ONLY, vec![entry("", &[])], vec![]).is_err());
        assert!(apply(
            &mut cfg,
            SPOKEN_ONLY,
            vec![],
            vec![shortcut("a b", "x"), shortcut("A  B", "y")]
        )
        .is_err());
        assert_eq!(cfg.dictionary, before.dictionary);
        assert_eq!(cfg.spoken_shortcuts, before.spoken_shortcuts);
    }

    #[test]
    fn both_on_validates_both_lists_together() {
        let mut cfg = saved();
        let err = apply(
            &mut cfg,
            BOTH,
            vec![entry("A", &["my site"])],
            vec![shortcut("My Site", "https://example.com")],
        );
        assert!(err.is_err());
        apply(
            &mut cfg,
            BOTH,
            vec![entry(" A ", &["x"])],
            vec![shortcut(" my  site ", "https://example.com")],
        )
        .unwrap();
        assert_eq!(cfg.dictionary, vec![entry("A", &["x"])]);
        assert_eq!(
            cfg.spoken_shortcuts,
            vec![shortcut("my site", "https://example.com")]
        );
    }

    #[test]
    fn nothing_is_read_or_saved_with_both_hidden() {
        let mut cfg = saved();
        let before = cfg.clone();
        assert!(apply(&mut cfg, NONE, vec![], vec![]).is_err());
        assert_eq!(cfg.dictionary, before.dictionary);
        assert_eq!(cfg.spoken_shortcuts, before.spoken_shortcuts);
        assert!(require_enabled(NONE).is_err());
        assert_eq!(
            require_enabled(features::BUILT).is_ok(),
            cfg!(feature = "personal-dictionary") || cfg!(feature = "spoken-shortcuts")
        );
    }

    #[test]
    fn panel_sees_only_enabled_lists() {
        let cfg = saved();
        let shown = visible(&cfg, DICTIONARY_ONLY);
        assert_eq!(shown.dictionary, cfg.dictionary);
        assert!(shown.spoken_shortcuts.is_empty());
        let shown = visible(&cfg, SPOKEN_ONLY);
        assert!(shown.dictionary.is_empty());
        assert_eq!(shown.spoken_shortcuts, cfg.spoken_shortcuts);
        assert_eq!(
            visible(&cfg, NONE),
            PersonalState {
                dictionary: vec![],
                spoken_shortcuts: vec![]
            }
        );
    }
}
