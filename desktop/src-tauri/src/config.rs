//! User configuration, shared with the Python prototype at
//! `~/.config/gretchen-flow/config.json`. The desktop app uses the `shortcuts`
//! key (a list of Tauri accelerators, or "Fn"); the Python app's `hotkey` key
//! is left alone.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const DEFAULT_MODEL: &str = "parakeet-tdt-0.6b-v2";

pub fn storage_name() -> &'static str {
    if cfg!(feature = "test-build") {
        "gretchen-flow-test"
    } else {
        "gretchen-flow"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Parakeet v2 (default), a ggml Whisper model name, or an absolute ggml path.
    pub model: String,
    /// Language code, or "auto" to detect.
    pub language: String,
    /// Active push-to-talk shortcuts (up to 3). "Fn" means the Fn/Globe key;
    /// any other entry is a Tauri accelerator (e.g. "Cmd+Shift+Space").
    pub shortcuts: Vec<String>,
    /// "toggle" (press to start/stop) or "hold" (push-to-talk).
    pub hotkey_mode: String,
    /// Optional recovery controls, configured independently of dictation keys.
    pub cancel_shortcut: Option<String>,
    pub retry_shortcut: Option<String>,
    pub recovery_shortcut: Option<String>,
    /// Insert a period when the speaker pauses at least this long (ms).
    /// 0 disables pause punctuation.
    pub pause_punctuation_ms: u64,
    /// Strip filler words ("um", "uh", ...) from transcriptions.
    pub remove_fillers: bool,
    /// Format spoken lists ("one, ... two, ..." / "first, ... second, ...")
    /// as numbered lines.
    pub auto_lists: bool,
    /// Glossary: names and jargon whose casing is protected in output,
    /// e.g. ["Greta Flow", "Tauri", "Kope"].
    pub vocabulary: Vec<String>,
    /// Global corrections applied after recognition: explicit misheard
    /// variants -> one canonical spelling.
    pub dictionary: Vec<crate::dictionary::DictionaryEntry>,
    /// Global whole-phrase expansions, e.g. "my email" -> an address.
    pub spoken_shortcuts: Vec<crate::dictionary::SpokenShortcut>,
    pub history: crate::history::Policy,
    pub streaming: bool,
    pub profile: crate::profile::Profile,
    pub profiles: std::collections::BTreeMap<String, crate::profile::Profile>,
    pub active_profile: Option<String>,
    /// Bundle identifier -> profile name.
    pub app_profiles: std::collections::BTreeMap<String, String>,
    /// Idle tray badge: "dark" (white art on black) or "light" (black on
    /// white). Clicking the tray icon toggles and saves this.
    pub icon_theme: String,
    /// Local MLX folder used for meeting summaries; unset until the user
    /// downloads or chooses one.
    #[serde(default)]
    pub summary_model: Option<String>,
    /// Keep unknown keys (e.g. the Python app's settings) intact on save.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            model: DEFAULT_MODEL.into(),
            language: "en".into(),
            // Fn/Globe is the default push-to-talk key; users add up to 2 more.
            shortcuts: vec!["Fn".into()],
            hotkey_mode: "hold".into(),
            cancel_shortcut: None,
            retry_shortcut: None,
            recovery_shortcut: None,
            pause_punctuation_ms: 700,
            remove_fillers: true,
            auto_lists: true,
            vocabulary: vec!["Gretchen Flow".into()],
            dictionary: Vec::new(),
            spoken_shortcuts: Vec::new(),
            history: Default::default(),
            streaming: false,
            profile: Default::default(),
            profiles: Default::default(),
            active_profile: None,
            app_profiles: Default::default(),
            icon_theme: "dark".into(),
            summary_model: None,
            extra: serde_json::Map::new(),
        }
    }
}

pub fn config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join(storage_name())
        .join("config.json")
}

impl Config {
    pub fn for_app(&self, bundle: Option<&str>) -> Self {
        let mut cfg = self.clone();
        let name = bundle
            .and_then(|b| self.app_profiles.get(b))
            .or(self.active_profile.as_ref());
        if let Some(profile) = name.and_then(|n| self.profiles.get(n)) {
            cfg.profile = profile.clone();
        }
        cfg.profile.vocabulary.extend(self.vocabulary.clone());
        cfg.vocabulary = cfg.profile.vocabulary.clone();
        cfg.profile.personal = crate::dictionary::Personal {
            dictionary: self.dictionary.clone(),
            shortcuts: self.spoken_shortcuts.clone(),
        };
        cfg
    }

    /// Drop the lists of personal features that are off in this build, so a
    /// dictation snapshot never applies them. Use only on per-dictation
    /// copies: the live config and the file keep the user's entries.
    pub fn without_hidden_features(self) -> Self {
        self.with_features(
            crate::dictionary::PERSONAL_DICTIONARY,
            crate::dictionary::SPOKEN_SHORTCUTS,
        )
    }

    fn with_features(mut self, dictionary: bool, spoken_shortcuts: bool) -> Self {
        if !dictionary {
            self.dictionary.clear();
        }
        if !spoken_shortcuts {
            self.spoken_shortcuts.clear();
        }
        self
    }

    pub fn load() -> Self {
        let path = config_path();
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Self>(&s).ok())
            .map(|mut cfg| {
                if cfg.model.is_empty() {
                    cfg.model = DEFAULT_MODEL.into();
                }
                cfg
            })
            .unwrap_or_default()
    }

    /// Write the file atomically and report failures.
    pub fn try_save(&self) -> std::io::Result<()> {
        let path = config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json + "\n")?;
        std::fs::rename(&tmp, &path)
    }

    pub fn save(&self) {
        let path = config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json + "\n");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_config_defaults_to_parakeet() {
        assert_eq!(Config::default().model, DEFAULT_MODEL);
        assert_eq!(
            serde_json::from_str::<Config>("{}").unwrap().model,
            DEFAULT_MODEL
        );
    }
    #[test]
    fn explicit_whisper_choice_and_unknown_settings_survive() {
        let cfg: Config =
            serde_json::from_str(r#"{"model":"large-v3-turbo","custom":true}"#).unwrap();
        assert_eq!(cfg.model, "large-v3-turbo");
        assert_eq!(serde_json::to_value(cfg).unwrap()["custom"], true);
    }
    #[test]
    fn profiles_round_trip_and_snapshot_overrides_are_isolated() {
        let mut cfg = Config::default();
        cfg.profiles.insert(
            "code".into(),
            crate::profile::Profile {
                mode: crate::profile::Mode::Literal,
                ..Default::default()
            },
        );
        cfg.app_profiles
            .insert("com.example.editor".into(), "code".into());
        let snapshot = cfg.for_app(Some("com.example.editor"));
        cfg.profiles.clear();
        assert_eq!(snapshot.profile.mode, crate::profile::Mode::Literal);
        let copy: Config =
            serde_json::from_str(&serde_json::to_string(&snapshot).unwrap()).unwrap();
        assert_eq!(copy.profile.mode, crate::profile::Mode::Literal);
        assert_eq!(copy.vocabulary, snapshot.vocabulary);
        assert!(!copy.streaming);
    }

    fn personal_config() -> Config {
        let json = r#"{"dictionary":[{"canonical":"Dana Kope","variants":["Dana Cope"],"enabled":true}],
            "spoken_shortcuts":[{"phrase":"my email","text":"user@example.com","enabled":true}]}"#;
        serde_json::from_str(json).unwrap()
    }

    fn dictate(cfg: Config) -> String {
        let snap = cfg.for_app(None);
        snap.profile
            .format("email Dana Cope at my email", true, true, false)
    }

    #[test]
    fn hidden_personal_features_are_not_applied_to_dictations() {
        let cfg = personal_config();
        assert_eq!(
            dictate(cfg.clone().with_features(false, false)),
            "email Dana Cope at my email."
        );
        assert_eq!(
            dictate(cfg.clone().with_features(true, false)),
            "email Dana Kope at my email."
        );
        assert_eq!(
            dictate(cfg.clone().with_features(false, true)),
            "email Dana Cope at user@example.com."
        );
        assert_eq!(
            dictate(cfg.with_features(true, true)),
            "email Dana Kope at user@example.com."
        );
    }

    #[test]
    fn build_flags_decide_what_dictations_apply() {
        let cfg = personal_config();
        let snap = cfg.clone().without_hidden_features();
        assert_eq!(
            !snap.dictionary.is_empty(),
            crate::dictionary::PERSONAL_DICTIONARY
        );
        assert_eq!(
            !snap.spoken_shortcuts.is_empty(),
            crate::dictionary::SPOKEN_SHORTCUTS
        );
        // The original (live) config keeps the user's entries either way.
        assert_eq!(cfg.dictionary.len(), 1);
        assert_eq!(cfg.spoken_shortcuts.len(), 1);
    }
}
