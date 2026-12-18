//! User configuration, shared with the Python prototype at
//! `~/.config/gretchen-flow/config.json`. The desktop app uses the `shortcuts`
//! key (a list of Tauri accelerators, or "Fn"); the Python app's `hotkey` key
//! is left alone.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
            hotkey_mode: "toggle".into(),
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
    pub fn load() -> Self {
        Self::read_settings(&config_path(), false).unwrap_or_default()
    }

    /// Older desktop builds wrote the hold default on unrelated saves (even
    /// model selection). Migrate that file shape once. A minimal hand-written
    /// config or a choice made through the new menu keeps its explicit mode.
    pub fn startup() -> Self {
        let path = config_path();
        match Self::read_settings(&path, true) {
            Ok(cfg) => cfg,
            Err(error) => {
                log::warn!("Unable to migrate shortcut mode: {error}");
                Self::load()
            }
        }
    }

    fn read_settings(path: &Path, startup: bool) -> std::io::Result<Self> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        let mut cfg: Self = serde_json::from_slice(&bytes)?;
        if cfg.model.is_empty() {
            cfg.model = DEFAULT_MODEL.into();
        }
        if startup && cfg.hotkey_mode == "hold" && !cfg.extra.contains_key("hotkey_mode_version") {
            let saved: serde_json::Value = serde_json::from_slice(&bytes)?;
            if ["shortcuts", "model", "icon_theme", "pause_punctuation_ms"]
                .iter()
                .all(|key| saved.get(key).is_some())
            {
                cfg.hotkey_mode = "toggle".into();
                cfg.write_to(path)?;
            }
        }
        Ok(cfg)
    }

    pub fn set_hotkey_mode(&mut self, mode: &str) -> Result<(), String> {
        self.save_mode(mode, &config_path())
            .map_err(|e| format!("Couldn't save shortcut mode: {e}"))
    }

    fn save_mode(&mut self, mode: &str, path: &Path) -> std::io::Result<()> {
        if !matches!(mode, "hold" | "toggle") {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Unknown shortcut mode",
            ));
        }
        let mut disk = Self::read_settings(path, false)?;
        disk.hotkey_mode = mode.into();
        disk.write_to(path)?;
        self.hotkey_mode = disk.hotkey_mode;
        Ok(())
    }

    /// Write the file atomically and report failures.
    pub fn try_save(&self) -> std::io::Result<()> {
        self.write_to(&config_path())
    }

    fn write_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = self.settings_json()?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json + "\n")?;
        std::fs::rename(&tmp, path)
    }

    // Mark every desktop save, including unrelated changes made after a
    // hand-written hold selection. Never migrate such a file next launch.
    fn settings_json(&self) -> std::io::Result<String> {
        let mut settings = serde_json::to_value(self)?;
        if settings.get("hotkey_mode_version").is_none() {
            settings["hotkey_mode_version"] = 1.into();
        }
        Ok(serde_json::to_string_pretty(&settings)?)
    }

    pub fn save(&self) {
        let path = config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = self.settings_json() {
            let _ = std::fs::write(path, json + "\n");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tap_default_and_legacy_migration_preserve_subsequent_choices() {
        let dir = std::env::temp_dir().join(format!("greta-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        assert_eq!(Config::default().hotkey_mode, "toggle");
        assert_eq!(
            serde_json::from_str::<Config>("{}").unwrap().hotkey_mode,
            "toggle"
        );
        std::fs::write(&path, r#"{"hotkey_mode":"hold"}"#).unwrap();
        assert_eq!(
            Config::read_settings(&path, true).unwrap().hotkey_mode,
            "hold"
        );
        let mut old = Config {
            hotkey_mode: "hold".into(),
            ..Config::default()
        };
        old.extra.insert("custom".into(), true.into());
        std::fs::write(&path, serde_json::to_vec(&old).unwrap()).unwrap();
        let mut live = Config::read_settings(&path, true).unwrap();
        assert_eq!(live.hotkey_mode, "toggle");
        assert_eq!(
            Config::read_settings(&path, false).unwrap().hotkey_mode,
            "toggle"
        );
        for mode in ["hold", "toggle"] {
            live.save_mode(mode, &path).unwrap();
            let saved = Config::read_settings(&path, true).unwrap();
            assert_eq!(saved.hotkey_mode, mode);
            assert_eq!(saved.extra["custom"], true);
        }
        assert!(live.save_mode("invalid", &path).is_err());
        std::fs::write(&path, "bad json").unwrap();
        assert!(live.save_mode("hold", &path).is_err());
        assert_eq!(live.hotkey_mode, "toggle");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "bad json");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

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
}
