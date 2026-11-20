//! Speech-model registry and the separate summary-model setting.
//!
//! Parakeet v2 is built in and stays the default. Users add other speech
//! models by pointing at files they installed themselves; only whisper.cpp
//! ggml files can run, so everything else is rejected with a reason before it
//! is saved. Cycling moves through installed models only and never downloads.
use crate::config::{Config, ModelEntry, DEFAULT_MODEL};
use crate::locks::MutexExt;
use crate::setup::set_model;
use crate::tray::{refresh_menu, MODEL_CHOICES};
use crate::{model, AppState};
use serde::Serialize;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Manager};

/// whisper.cpp's `GGML_FILE_MAGIC` (0x67676d6c) as stored little-endian.
const GGML_MAGIC: &[u8; 4] = b"lmgg";
const GGUF_MAGIC: &[u8; 4] = b"GGUF";

const SUPPORTED: &str =
    "Supported speech models: Parakeet v2 (built in) and whisper.cpp ggml .bin files.";

fn read_magic(path: &Path) -> Result<[u8; 4], String> {
    let mut magic = [0u8; 4];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .map_err(|_| "This file can't be read or is too small to be a model.".to_string())?;
    Ok(magic)
}

/// Check a user-supplied speech-model path and return its canonical form.
pub fn inspect_asr_file(path: &str) -> Result<PathBuf, String> {
    let path = path.trim();
    if path.is_empty() {
        return Err("Enter the full path to a model file.".into());
    }
    let p = Path::new(path);
    if !p.is_absolute() {
        return Err("Use a full path that starts with /.".into());
    }
    let meta = std::fs::metadata(p).map_err(|_| format!("No file at {path}."))?;
    if meta.is_dir() {
        return Err(format!(
            "Folders can't be added (Core ML and other model folders aren't supported). {SUPPORTED}"
        ));
    }
    match &read_magic(p)? {
        GGML_MAGIC => p
            .canonicalize()
            .map_err(|_| format!("No file at {path}.")),
        GGUF_MAGIC => Err(format!(
            "This is a GGUF file (llama.cpp format), which the speech engine can't load. {SUPPORTED}"
        )),
        _ => Err(format!("This isn't a whisper.cpp ggml model. {SUPPORTED}")),
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SummaryStatus {
    pub path: Option<String>,
    /// "none", "missing", or "no-runtime".
    pub state: &'static str,
    pub detail: String,
}

/// Describe the configured summary model. This build has no summary runtime,
/// so a valid file is recorded but never run.
pub fn summary_status(path: Option<&str>) -> SummaryStatus {
    let Some(path) = path else {
        return SummaryStatus {
            path: None,
            state: "none",
            detail: "No summary model set. Meeting summaries and action items are off.".into(),
        };
    };
    let p = Path::new(path);
    if !p.is_file() {
        return SummaryStatus {
            path: Some(path.into()),
            state: "missing",
            detail: format!("No file at {path}. Summaries are off."),
        };
    }
    let format = match read_magic(p) {
        Ok(m) if &m == GGUF_MAGIC => "GGUF model file",
        Ok(_) => "file of unknown format",
        Err(_) => "unreadable file",
    };
    SummaryStatus {
        path: Some(path.into()),
        state: "no-runtime",
        detail: format!(
            "Saved ({format}). Summaries stay off: this version has no local summary engine to run it."
        ),
    }
}

/// Add a validated model, or return the existing entry for the same file.
pub fn add_entry(cfg: &mut Config, path: &str, label: Option<&str>) -> Result<ModelEntry, String> {
    let canonical = inspect_asr_file(path)?.to_string_lossy().to_string();
    if let Some(existing) = cfg.asr_models.iter().find(|e| e.path == canonical) {
        return Ok(existing.clone());
    }
    let label = label
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| file_label(&canonical));
    let entry = ModelEntry {
        label,
        path: canonical,
    };
    cfg.asr_models.push(entry.clone());
    Ok(entry)
}

fn file_label(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

fn builtin_label(name: &str) -> Option<&'static str> {
    MODEL_CHOICES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, l)| *l)
}

/// Models that can be selected right now without downloading anything, in
/// cycle order: Parakeet, downloaded built-in Whisper models, then the user's
/// own files.
pub fn installed_ids(cfg: &Config, exists: impl Fn(&str) -> bool) -> Vec<String> {
    let mut ids: Vec<String> = MODEL_CHOICES
        .iter()
        .map(|(n, _)| n.to_string())
        .filter(|n| exists(n))
        .collect();
    for entry in &cfg.asr_models {
        if exists(&entry.path) && !ids.contains(&entry.path) {
            ids.push(entry.path.clone());
        }
    }
    ids
}

/// The model after `current`, or None when there is nothing else to switch to.
pub fn next_model(ids: &[String], current: &str) -> Option<String> {
    let next = match ids.iter().position(|id| id == current) {
        Some(i) => ids.get((i + 1) % ids.len())?,
        None => ids.first()?,
    };
    (next != current).then(|| next.clone())
}

fn on_disk(id: &str) -> bool {
    if id.starts_with('/') {
        inspect_asr_file(id).is_ok()
    } else {
        model::model_path(id).exists()
    }
}

#[derive(Serialize)]
pub struct ModelRow {
    id: String,
    label: String,
    /// "built-in", "download", or "file".
    source: &'static str,
    path: Option<String>,
    installed: bool,
    active: bool,
    default: bool,
    problem: Option<String>,
}

#[derive(Serialize)]
pub struct ModelsState {
    active: String,
    active_label: String,
    ready: bool,
    can_cycle: bool,
    rows: Vec<ModelRow>,
    summary: SummaryStatus,
}

fn label_for(cfg: &Config, id: &str) -> String {
    if let Some(label) = builtin_label(id) {
        return label.to_string();
    }
    cfg.asr_models
        .iter()
        .find(|e| e.path == id)
        .map(|e| e.label.clone())
        .unwrap_or_else(|| file_label(id))
}

fn build_state(cfg: &Config, active: &str, ready: bool) -> ModelsState {
    let mut rows = vec![];
    for (name, label) in MODEL_CHOICES {
        let installed = model::model_path(name).exists();
        // Downloadable Whisper models only appear once on disk (or in use);
        // the new window never offers a download.
        if *name != DEFAULT_MODEL && !installed && *name != active {
            continue;
        }
        rows.push(ModelRow {
            id: name.to_string(),
            label: label.to_string(),
            source: if *name == DEFAULT_MODEL {
                "built-in"
            } else {
                "download"
            },
            path: None,
            installed,
            active: *name == active,
            default: *name == DEFAULT_MODEL,
            problem: (!installed).then(|| "Not downloaded yet".to_string()),
        });
    }
    let mut files: Vec<ModelEntry> = cfg.asr_models.clone();
    if active.starts_with('/') && !files.iter().any(|e| e.path == active) {
        files.push(ModelEntry {
            label: file_label(active),
            path: active.to_string(),
        });
    }
    for entry in files {
        let problem = inspect_asr_file(&entry.path).err();
        rows.push(ModelRow {
            id: entry.path.clone(),
            active: entry.path == active,
            label: entry.label,
            source: "file",
            installed: problem.is_none(),
            path: Some(entry.path),
            default: false,
            problem,
        });
    }
    let ids = installed_ids(cfg, on_disk);
    ModelsState {
        active: active.to_string(),
        active_label: label_for(cfg, active),
        ready,
        can_cycle: next_model(&ids, active).is_some(),
        rows,
        summary: summary_status(cfg.summary_model.as_deref()),
    }
}

/// Persist a registry change to disk and the live config.
fn update_config(
    app: &AppHandle,
    change: impl FnOnce(&mut Config) -> Result<(), String>,
) -> Result<(), String> {
    let mut cfg = Config::load();
    change(&mut cfg)?;
    cfg.save();
    {
        let state = app.state::<AppState>();
        let mut live = state.cfg.lock_recover();
        live.asr_models = cfg.asr_models.clone();
        live.summary_model = cfg.summary_model.clone();
    }
    refresh_menu(app);
    Ok(())
}

fn active_model(app: &AppHandle) -> String {
    app.state::<AppState>().current_model.lock_recover().clone()
}

#[tauri::command]
pub(crate) fn models_state(app: AppHandle) -> ModelsState {
    let state = app.state::<AppState>();
    let cfg = state.cfg.lock_recover().clone();
    let active = state.current_model.lock_recover().clone();
    build_state(&cfg, &active, state.engine_ready.load(Ordering::SeqCst))
}

/// Register a model file by path; it is not selected automatically.
#[tauri::command]
pub(crate) fn models_add_path(
    app: AppHandle,
    path: String,
    label: Option<String>,
) -> Result<String, String> {
    let mut added = String::new();
    update_config(&app, |cfg| {
        added = add_entry(cfg, &path, label.as_deref())?.path;
        Ok(())
    })?;
    Ok(added)
}

/// Native file picker that registers and then selects the chosen model.
#[tauri::command]
pub(crate) fn models_pick_file(app: AppHandle) -> Result<Option<String>, String> {
    let Some(path) = crate::setup::choose_model_file() else {
        return Ok(None);
    };
    register_and_select(&app, &path).map(Some)
}

pub(crate) fn register_and_select(app: &AppHandle, path: &str) -> Result<String, String> {
    let added = models_add_path(app.clone(), path.to_string(), None)?;
    set_model(app, &added);
    Ok(added)
}

#[tauri::command]
pub(crate) fn models_remove(app: AppHandle, path: String) -> Result<(), String> {
    if active_model(&app) == path {
        return Err("Switch to another model before removing this one.".into());
    }
    update_config(&app, |cfg| {
        cfg.asr_models.retain(|e| e.path != path);
        Ok(())
    })
}

#[tauri::command]
pub(crate) fn models_select(app: AppHandle, id: String) -> Result<(), String> {
    if id.starts_with('/') {
        inspect_asr_file(&id)?;
    } else if builtin_label(&id).is_none() {
        return Err("Unknown model.".into());
    } else if !model::model_path(&id).exists() {
        return Err("This model isn't downloaded. Choose an installed model.".into());
    }
    set_model(&app, &id);
    Ok(())
}

/// Switch to the next installed model. Returns its display name.
#[tauri::command]
pub(crate) fn models_cycle(app: AppHandle) -> Result<String, String> {
    let cfg = app.state::<AppState>().cfg.lock_recover().clone();
    let current = active_model(&app);
    let next = next_model(&installed_ids(&cfg, on_disk), &current)
        .ok_or("No other installed model to switch to. Add one under Models.")?;
    set_model(&app, &next);
    Ok(label_for(&cfg, &next))
}

#[tauri::command]
pub(crate) fn summary_model_set_path(
    app: AppHandle,
    path: String,
) -> Result<SummaryStatus, String> {
    let path = path.trim().to_string();
    let p = Path::new(&path);
    if !p.is_absolute() {
        return Err("Use a full path that starts with /.".into());
    }
    if !p.is_file() {
        return Err(format!("No file at {path}."));
    }
    let canonical = p
        .canonicalize()
        .map_err(|_| format!("No file at {path}."))?
        .to_string_lossy()
        .to_string();
    update_config(&app, |cfg| {
        cfg.summary_model = Some(canonical.clone());
        Ok(())
    })?;
    Ok(summary_status(Some(&canonical)))
}

#[tauri::command]
pub(crate) fn summary_model_clear(app: AppHandle) -> Result<(), String> {
    update_config(&app, |cfg| {
        cfg.summary_model = None;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir() -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "greta-models-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn file(dir: &Path, name: &str, bytes: &[u8]) -> String {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.canonicalize().unwrap().to_string_lossy().to_string()
    }

    #[test]
    fn only_ggml_files_are_accepted_and_others_explain_why() {
        let dir = temp_dir();
        let ggml = file(&dir, "ggml-tiny.bin", b"lmgg\x00\x01");
        assert_eq!(inspect_asr_file(&ggml).unwrap().to_string_lossy(), ggml);
        let gguf = file(&dir, "llm.gguf", b"GGUF\x03");
        assert!(inspect_asr_file(&gguf).unwrap_err().contains("GGUF"));
        let onnx = file(&dir, "model.onnx", b"\x08\x07onnx");
        assert!(inspect_asr_file(&onnx)
            .unwrap_err()
            .contains("isn't a whisper.cpp"));
        let tiny = file(&dir, "tiny.bin", b"lm");
        assert!(inspect_asr_file(&tiny).unwrap_err().contains("too small"));
        assert!(inspect_asr_file(dir.to_str().unwrap())
            .unwrap_err()
            .contains("Folders"));
        assert!(inspect_asr_file("relative/model.bin")
            .unwrap_err()
            .contains("full path"));
        assert!(inspect_asr_file(&format!("{}/missing.bin", dir.display()))
            .unwrap_err()
            .starts_with("No file"));
        assert!(inspect_asr_file("  ").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn adding_dedupes_by_canonical_path_and_defaults_the_label() {
        let dir = temp_dir();
        let path = file(&dir, "ggml-medium.en.bin", b"lmgg");
        let mut cfg = Config::default();
        let entry = add_entry(&mut cfg, &path, None).unwrap();
        assert_eq!(entry.label, "ggml-medium.en");
        let again = add_entry(
            &mut cfg,
            &format!("{}/./ggml-medium.en.bin", dir.display()),
            Some("Other"),
        )
        .unwrap();
        assert_eq!(again, entry);
        assert_eq!(cfg.asr_models.len(), 1);
        let bad = file(&dir, "bad.bin", b"nope");
        assert!(add_entry(&mut cfg, &bad, None).is_err());
        assert_eq!(cfg.asr_models.len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cycling_visits_installed_models_in_order_and_wraps() {
        let cfg = Config {
            asr_models: vec![
                ModelEntry {
                    label: "A".into(),
                    path: "/m/a.bin".into(),
                },
                ModelEntry {
                    label: "Gone".into(),
                    path: "/m/gone.bin".into(),
                },
            ],
            ..Default::default()
        };
        let present = ["/m/a.bin", DEFAULT_MODEL, "small"];
        let ids = installed_ids(&cfg, |id| present.contains(&id));
        assert_eq!(ids, vec![DEFAULT_MODEL, "small", "/m/a.bin"]);
        assert_eq!(next_model(&ids, DEFAULT_MODEL).as_deref(), Some("small"));
        assert_eq!(next_model(&ids, "/m/a.bin").as_deref(), Some(DEFAULT_MODEL));
        // A model that is no longer installed restarts the cycle at the default.
        assert_eq!(
            next_model(&ids, "/m/gone.bin").as_deref(),
            Some(DEFAULT_MODEL)
        );
        assert_eq!(next_model(&ids[..1], DEFAULT_MODEL), None);
        assert_eq!(next_model(&[], DEFAULT_MODEL), None);
    }

    #[test]
    fn summary_model_is_recorded_but_never_claimed_runnable() {
        assert_eq!(summary_status(None).state, "none");
        assert_eq!(summary_status(Some("/no/such/file.gguf")).state, "missing");
        let dir = temp_dir();
        let gguf = file(&dir, "s.gguf", b"GGUF");
        let status = summary_status(Some(&gguf));
        assert_eq!(status.state, "no-runtime");
        assert!(
            status.detail.contains("GGUF") && status.detail.contains("no local summary engine")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn default_stays_parakeet_and_registry_round_trips() {
        let mut cfg = Config::default();
        assert_eq!(cfg.model, DEFAULT_MODEL);
        cfg.asr_models.push(ModelEntry {
            label: "x".into(),
            path: "/x.bin".into(),
        });
        cfg.summary_model = Some("/s.gguf".into());
        let back: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back.asr_models, cfg.asr_models);
        assert_eq!(back.summary_model, cfg.summary_model);
        assert_eq!(back.model, DEFAULT_MODEL);
    }
}
