//! User configuration, shared with the Python prototype at
//! `~/.config/gretchen-flow/config.json`. The desktop app uses the `shortcuts`
//! key (a list of Tauri accelerators, or "Fn"); the Python app's `hotkey` key
//! is left alone.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri_plugin_global_shortcut::{Modifiers, Shortcut};

pub const DEFAULT_MODEL: &str = "parakeet-tdt-0.6b-v2";

#[cfg(all(feature = "test-build", feature = "compatpaste-build"))]
compile_error!("`test-build` and `compatpaste-build` are separate identities; enable at most one");

pub fn storage_name() -> &'static str {
    if cfg!(feature = "test-build") {
        "gretchen-flow-test"
    } else if cfg!(feature = "compatpaste-build") {
        "gretchen-flow-compatpaste"
    } else {
        "gretchen-flow"
    }
}

/// Model cache root, `~/.cache/<name>/models`. The release and test builds
/// share `gretchen-flow`; only the compatibility paste experiment is separate.
pub fn models_dir() -> PathBuf {
    let cache = if cfg!(feature = "compatpaste-build") {
        "gretchen-flow-compatpaste"
    } else {
        "gretchen-flow"
    };
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache")
        .join(cache)
        .join("models")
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
    /// Independent tap-to-talk binding. Existing shortcuts remain hold keys.
    pub tap_shortcut: String,
    pub show_recording_indicator: bool,
    /// Last shortcut group viewed in the editor. In a recording snapshot
    /// this is always overwritten by the binding that started that session.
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
    /// Speech-recognition models the user installed manually, by absolute
    /// path. Parakeet v2 is always available and stays the default; these are
    /// extra entries the user can switch or cycle between.
    pub asr_models: Vec<ModelEntry>,
    /// Local MLX folder used for meeting summaries; unset until the user
    /// downloads or chooses one.
    #[serde(default)]
    pub summary_model: Option<String>,
    /// Opt-in notification when an allowlisted meeting app uses the mic.
    #[serde(default)]
    pub meeting_prompt: PromptConfig,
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
            tap_shortcut: DEFAULT_TAP.into(),
            show_recording_indicator: true,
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
            asr_models: Vec::new(),
            summary_model: None,
            meeting_prompt: Default::default(),
            extra: serde_json::Map::new(),
        }
    }
}

/// A manually installed speech-recognition model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelEntry {
    /// Display name chosen by the user (defaults to the file name).
    pub label: String,
    /// Absolute path to the model file.
    pub path: String,
}

pub fn config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".config")
        .join(storage_name())
        .join("config.json")
}

const DEFAULT_TAP: &str = "Alt+Shift+D";

// A bare modifier fires before a chord using it reaches the shortcut plugin.
pub fn uses_modifier(key: &Shortcut, modifier: &str) -> bool {
    key.mods.contains(match modifier {
        "Ctrl" => Modifiers::CONTROL,
        "Cmd" => Modifiers::SUPER,
        "Alt" => Modifiers::ALT,
        "Shift" => Modifiers::SHIFT,
        _ => return false,
    })
}

impl Config {
    fn default_tap(&self) -> String {
        // Check aliases as well as bare modifiers already used for hold.
        for candidate in [
            DEFAULT_TAP,
            "Cmd+Shift+D",
            "Ctrl+Alt+D",
            "F13",
            "F14",
            "F15",
            "F16",
            "F17",
            "F18",
            "F19",
        ] {
            let Ok(key) = candidate.parse::<Shortcut>() else {
                continue;
            };
            let occupied = self
                .shortcuts
                .iter()
                .chain(self.cancel_shortcut.iter())
                .chain(self.retry_shortcut.iter())
                .chain(self.recovery_shortcut.iter())
                .any(|s| uses_modifier(&key, s) || s.parse::<Shortcut>().ok() == Some(key));
            if !occupied {
                return candidate.into();
            }
        }
        DEFAULT_TAP.into()
    }

    /// Absent in older configs by default. Preserve malformed values but
    /// fail closed for them, without discarding unrelated privacy settings.
    pub fn compatibility_paste(&self) -> bool {
        matches!(
            self.extra.get("compatibility_paste"),
            None | Some(serde_json::Value::Bool(true))
        )
    }

    pub fn set_compatibility_paste(&mut self, enabled: bool) {
        self.extra.insert(
            "compatibility_paste".into(),
            serde_json::Value::Bool(enabled),
        );
    }

    /// The per-dictation snapshot for the app `bundle`. The personal
    /// dictionary and spoken shortcuts are attached only when their build
    /// flags are on (see `features.rs`); the live config keeps them either way.
    pub fn for_app(&self, bundle: Option<&str>) -> Self {
        self.for_app_with(bundle, crate::features::BUILT)
    }

    pub(crate) fn for_app_with(
        &self,
        bundle: Option<&str>,
        features: crate::features::Features,
    ) -> Self {
        let mut cfg = self.clone();
        if !features.personal_dictionary {
            cfg.dictionary.clear();
        }
        if !features.spoken_shortcuts {
            cfg.spoken_shortcuts.clear();
        }
        let name = bundle
            .and_then(|b| self.app_profiles.get(b))
            .or(self.active_profile.as_ref());
        if let Some(profile) = name.and_then(|n| self.profiles.get(n)) {
            cfg.profile = profile.clone();
        }
        cfg.profile.vocabulary.extend(self.vocabulary.clone());
        cfg.vocabulary = cfg.profile.vocabulary.clone();
        cfg.profile.personal = crate::dictionary::Personal {
            dictionary: cfg.dictionary.clone(),
            shortcuts: cfg.spoken_shortcuts.clone(),
        };
        cfg
    }
    pub fn load() -> Self {
        Self::read_settings(&config_path(), false).unwrap_or_default()
    }

    /// Give legacy shortcut lists their own independent tap binding once.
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
        if cfg.hotkey_mode != "hold" {
            // Preserve the legacy behavior of treating any other mode as tap.
            cfg.hotkey_mode = "toggle".into();
        }
        if cfg.model.is_empty() {
            cfg.model = DEFAULT_MODEL.into();
        }
        let mut saved: serde_json::Value = serde_json::from_slice(&bytes)?;
        let legacy = saved.get("tap_shortcut").is_none();
        if legacy {
            cfg.tap_shortcut = cfg.default_tap();
            saved["tap_shortcut"] = cfg.tap_shortcut.clone().into();
        }
        // Preserve the previous migration for readers of the old setting.
        // It never changes which shortcuts start a hold recording.
        let migrate_mode = cfg.hotkey_mode == "hold"
            && !cfg.extra.contains_key("hotkey_mode_version")
            && ["shortcuts", "model", "icon_theme", "pause_punctuation_ms"]
                .iter()
                .all(|key| saved.get(key).is_some());
        if startup && (legacy || migrate_mode) {
            if migrate_mode {
                saved["hotkey_mode"] = "toggle".into();
                cfg.hotkey_mode = "toggle".into();
            }
            Self::write_settings(path, saved)?;
        }
        Ok(cfg)
    }

    // Compatibility with the original shortcut editor and practice screen.
    // This selection never controls registration or dictation.
    pub fn editor_shortcuts(&self) -> &[String] {
        if self.hotkey_mode == "hold" {
            &self.shortcuts
        } else {
            std::slice::from_ref(&self.tap_shortcut)
        }
    }

    pub fn select_shortcut_group(&mut self, mode: &str) -> Result<(), String> {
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
        self.update_settings(path, |saved| saved["hotkey_mode"] = mode.into())?;
        self.hotkey_mode = mode.into();
        Ok(())
    }

    pub fn save_shortcuts(&self, path: &Path) -> std::io::Result<()> {
        self.update_settings(path, |saved| {
            saved["shortcuts"] = self.shortcuts.clone().into();
            saved["tap_shortcut"] = self.tap_shortcut.clone().into();
        })
    }

    pub fn set_indicator(&mut self, enabled: bool, path: &Path) -> std::io::Result<()> {
        self.update_settings(path, |saved| {
            saved["show_recording_indicator"] = enabled.into()
        })?;
        self.show_recording_indicator = enabled;
        Ok(())
    }

    fn update_settings(
        &self,
        path: &Path,
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> std::io::Result<()> {
        let mut saved: serde_json::Value = match std::fs::read(path) {
            Ok(bytes) => {
                // Never replace a file we cannot load.
                serde_json::from_slice::<Self>(&bytes)?;
                serde_json::from_slice(&bytes)?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::to_value(self)?,
            Err(e) => return Err(e),
        };
        edit(&mut saved);
        Self::write_settings(path, saved)
    }

    /// Write the file atomically and report failures.
    pub fn try_save(&self) -> std::io::Result<()> {
        Self::write_settings(&config_path(), serde_json::to_value(self)?)
    }

    fn write_settings(path: &Path, mut settings: serde_json::Value) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Mark every desktop save, including unrelated changes made after a
        // hand-written hold selection. Never migrate such a file next launch.
        if settings.get("hotkey_mode_version").is_none() {
            settings["hotkey_mode_version"] = 1.into();
        }
        // An upgrade must not make private settings readable by other users.
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let tmp = path.with_extension(format!(
            "{}.{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let json = serde_json::to_string_pretty(&settings)? + "\n";
        let mut out = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = out
            .write_all(json.as_bytes())
            .and_then(|_| std::fs::rename(&tmp, path));
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result
    }

    pub fn save(&self) {
        if let Err(error) = self.try_save() {
            log::warn!("Couldn't save settings: {error}");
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
        let mut legacy = serde_json::to_value(old).unwrap();
        legacy["history"]["future_option"] = true.into();
        std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let mut live = Config::read_settings(&path, true).unwrap();
        assert_eq!(live.hotkey_mode, "toggle");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o077,
            0
        );
        assert_eq!(
            Config::read_settings(&path, false).unwrap().hotkey_mode,
            "toggle"
        );
        for mode in ["hold", "toggle"] {
            live.save_mode(mode, &path).unwrap();
            let saved = Config::read_settings(&path, true).unwrap();
            assert_eq!(saved.hotkey_mode, mode);
            assert_eq!(saved.extra["custom"], true);
            let disk: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(disk["history"]["future_option"], true);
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
    fn legacy_hold_keys_tap_binding_and_hidden_indicator_survive_restart() {
        let dir = std::env::temp_dir().join(format!("greta-controls-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        assert!(Config::default().show_recording_indicator);
        let occupied = Config {
            shortcuts: vec!["Option+Shift+D".into(), "Cmd".into()],
            retry_shortcut: Some("Control+Alt+D".into()),
            ..Config::default()
        };
        assert_eq!(occupied.default_tap(), "F13");
        for mode in ["hold", "toggle"] {
            let old = serde_json::json!({
                "shortcuts": ["Fn", "Ctrl+Space", "Ctrl"], "hotkey_mode": mode,
                "hotkey_mode_version": 1, "history": {"future": true}
            });
            std::fs::write(&path, old.to_string()).unwrap();
            let mut cfg = Config::read_settings(&path, true).unwrap();
            assert_eq!(cfg.shortcuts, ["Fn", "Ctrl+Space", "Ctrl"]);
            assert_eq!(cfg.tap_shortcut, DEFAULT_TAP);
            if mode == "hold" {
                assert_eq!(cfg.editor_shortcuts(), ["Fn", "Ctrl+Space", "Ctrl"]);
            } else {
                assert_eq!(cfg.editor_shortcuts(), [DEFAULT_TAP]);
            }
            assert!(cfg.show_recording_indicator);
            cfg.set_indicator(false, &path).unwrap();
            cfg.shortcuts[1] = "Ctrl+J".into();
            cfg.tap_shortcut = "Alt+K".into();
            cfg.save_shortcuts(&path).unwrap();
            let mut next = Config::read_settings(&path, true).unwrap();
            assert_eq!(next.shortcuts, ["Fn", "Ctrl+J", "Ctrl"]);
            assert_eq!(next.tap_shortcut, "Alt+K");
            assert!(!next.show_recording_indicator);
            let disk: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(disk["history"]["future"], true);
            std::fs::write(&path, "bad json").unwrap();
            assert!(next.set_indicator(true, &path).is_err());
            assert!(!next.show_recording_indicator);
            assert!(next.save_shortcuts(&path).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "bad json");
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn history_limit_round_trips_and_keep_all_persists_as_null() {
        assert_eq!(
            serde_json::from_str::<Config>("{}")
                .unwrap()
                .history
                .max_entries,
            None
        );
        let mut cfg = Config::default();
        cfg.history.max_entries = Some(200);
        let back: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back.history.max_entries, Some(200));
        cfg.history.max_entries = None;
        let json = serde_json::to_value(&cfg).unwrap();
        assert!(json["history"]["max_entries"].is_null());
        let back: Config = serde_json::from_value(json).unwrap();
        assert_eq!(back.history.max_entries, None);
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
    #[test]
    fn build_storage_and_model_cache_follow_the_build_identity() {
        // Names approved for each build identity (release, shared test build,
        // compatibility paste experiment).
        let (storage, cache) = if cfg!(feature = "test-build") {
            ("gretchen-flow-test", "gretchen-flow")
        } else if cfg!(feature = "compatpaste-build") {
            ("gretchen-flow-compatpaste", "gretchen-flow-compatpaste")
        } else {
            ("gretchen-flow", "gretchen-flow")
        };
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
        assert_eq!(
            config_path(),
            home.join(".config").join(storage).join("config.json")
        );
        assert_eq!(models_dir(), home.join(".cache").join(cache).join("models"));
        if cfg!(feature = "compatpaste-build") {
            for shared in ["gretchen-flow", "gretchen-flow-test"] {
                assert!(!config_path().starts_with(home.join(".config").join(shared)));
                assert!(!models_dir().starts_with(home.join(".cache").join(shared)));
            }
        }
    }

    /// JSON merge patch (RFC 7396), as `cargo tauri build --config` applies
    /// an overlay to `tauri.conf.json`.
    fn merge(base: &mut serde_json::Value, overlay: &serde_json::Value) {
        match (base, overlay) {
            (serde_json::Value::Object(base), serde_json::Value::Object(overlay)) => {
                for (key, value) in overlay {
                    if value.is_null() {
                        base.remove(key);
                    } else {
                        merge(base.entry(key).or_insert(serde_json::Value::Null), value);
                    }
                }
            }
            (base, overlay) => *base = overlay.clone(),
        }
    }

    #[test]
    fn compatpaste_bundle_identity_is_distinct() {
        let read = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let release = read(include_str!("../tauri.conf.json"));
        let test = read(include_str!("../tauri.test.conf.json"));
        let mut compat = release.clone();
        merge(
            &mut compat,
            &read(include_str!("../tauri.compatpaste.conf.json")),
        );
        assert_eq!(
            compat["identifier"],
            "com.matthewkope.gretchenflow.compatpaste"
        );
        assert_eq!(compat["productName"], "Greta Flow Compatibility Test");
        for other in [&release, &test] {
            assert_ne!(compat["identifier"], other["identifier"]);
            assert_ne!(compat["productName"], other["productName"]);
        }
        assert_eq!(compat["bundle"]["targets"], serde_json::json!(["app"]));
        // Inherited, not redefined: the Parakeet helper mapping and the
        // minimum macOS version the app ships with.
        assert_eq!(
            compat["bundle"]["resources"],
            serde_json::json!({"../parakeet/staging/": "parakeet/"})
        );
        let mac = &compat["bundle"]["macOS"];
        assert_eq!(mac["minimumSystemVersion"], "14.0");
        assert_eq!(mac["signingIdentity"], "-");
        assert_eq!(mac["entitlements"], "entitlements.plist");
    }

    #[test]
    fn compatibility_paste_setter_only_touches_its_own_key() {
        let mut cfg: Config =
            serde_json::from_str(r#"{"shortcuts":["Fn"],"history":{"enabled":false}}"#).unwrap();
        assert!(cfg.compatibility_paste(), "on by default");
        cfg.set_compatibility_paste(true);
        assert!(cfg.compatibility_paste());
        let saved = serde_json::to_value(&cfg).unwrap();
        assert_eq!(saved["compatibility_paste"], true);
        cfg.set_compatibility_paste(false);
        assert!(!cfg.compatibility_paste());
        let saved = serde_json::to_value(&cfg).unwrap();
        assert_eq!(saved["compatibility_paste"], false);
        let mut loaded: Config = serde_json::from_value(saved).unwrap();
        assert!(!loaded.compatibility_paste());
        loaded.set_compatibility_paste(true);
        let loaded: Config =
            serde_json::from_str(&serde_json::to_string(&loaded).unwrap()).unwrap();
        assert!(loaded.compatibility_paste());
        assert!(!loaded.history.enabled);
        assert_eq!(cfg.shortcuts, ["Fn"]);
    }

    #[test]
    fn compatibility_paste_key_never_discards_other_settings() {
        assert!(Config::default().compatibility_paste());
        for (value, enabled) in [
            ("true", true),
            ("false", false),
            ("null", false),
            ("\"yes\"", false),
            ("1", false),
        ] {
            let text =
                format!(r#"{{"history":{{"enabled":false}},"compatibility_paste":{value}}}"#);
            let cfg: Config = serde_json::from_str(&text).unwrap();
            assert!(!cfg.history.enabled, "{value}");
            assert_eq!(cfg.compatibility_paste(), enabled, "{value}");
            assert_eq!(
                cfg.for_app(Some("com.microsoft.teams2"))
                    .compatibility_paste(),
                enabled
            );
            let saved: serde_json::Value =
                serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
            assert_eq!(
                saved["compatibility_paste"],
                serde_json::from_str::<serde_json::Value>(value).unwrap()
            );
        }
    }
}

/// Opt-in meeting-app prompt settings (used by `meeting_detect`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PromptConfig {
    /// "Ask to take notes when a meeting app uses the microphone".
    pub enabled: bool,
    /// Show the confirm panel in Greta's window instead of relying only on
    /// a system notification.
    pub in_app_prompt: bool,
    /// Allowlisted bundle ids the user never wants to be asked about.
    pub never_ask: Vec<String>,
}
