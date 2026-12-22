//! Greta Flow — menu-bar push-to-talk dictation.
//!
//! The menu bar ¿ shows the app state: quiet template glyph when idle,
//! bold glowing red while recording, amber while transcribing, with a ↓
//! suffix while the model downloads.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

mod audio;
mod bindings;
mod clipboard;
mod config;
mod dictionary;
mod engine;
mod features;
mod history;
mod history_cmds;
mod inject;
mod lists;
mod locks;
mod maintenance;
mod meeting;
mod meeting_detect;
mod meeting_notes;
mod metrics;
mod model;
mod models;
mod parakeet;
mod profile;
mod self_test;
mod session;
mod stats;
mod streaming;
mod summary;
mod system_audio;
mod transcribe;

use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

mod commands;
mod dictation;
mod dictionary_commands;
mod hotkey;
mod indicator;
mod meeting_cmds;
mod practice;
mod setup;
mod setup_status;
mod tray;

struct AppState {
    recorder: audio::Recorder,
    sessions: Mutex<session::Sessions>,
    bindings: Mutex<bindings::Bindings>,
    engine: Arc<Mutex<Option<engine::Engine>>>,
    phase: Mutex<indicator::Phase>,
    engine_ready: AtomicBool,
    model_generation: AtomicU64,
    model_status: Mutex<Option<setup_status::ModelStatus>>,
    processing: AtomicBool,
    /// Bitmask of CGEventFlags for bare-modifier hotkeys currently active
    /// (Fn, Ctrl, Cmd, Alt, Shift) — driven by the low-level flags listener.
    watched_flags: AtomicU64,
    tap_flag: AtomicU64,
    /// When the recorder window is open to change an existing shortcut, this
    /// holds the accelerator being replaced (None means "add a new one").
    pending_replace: Mutex<Option<String>>,
    /// The active Whisper model name (changeable from the menu).
    current_model: Mutex<String>,
    active_model: Mutex<String>,
    /// Live config; replaced wholesale by "Reload Config".
    cfg: Mutex<config::Config>,
    /// Full texts behind the tray's "Recent" items, newest first.
    history_items: Mutex<Vec<String>>,
    /// The single meeting slot; dictation is refused while it is active.
    meeting: meeting::Controller,
}

fn main() {
    if self_test::run_if_requested() {
        return;
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let cfg = config::Config::startup();
    history::configure(cfg.history.clone());
    log::info!(
        "Gretchen Flow starting (model: {}, hold: {}, tap: {})",
        cfg.model,
        cfg.shortcuts.join(", "),
        cfg.tap_shortcut
    );

    let startup_plan = bindings::Plan::startup(&cfg);

    // Surface panics in the log — an unwind across a system callback aborts
    // the process with no crash report otherwise.
    std::panic::set_hook(Box::new(|info| {
        log::error!("PANIC: {info}");
    }));

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            setup_status::setup_model_status,
            setup_status::setup_disk_space,
            setup_status::setup_permissions,
            setup_status::setup_saved_step,
            setup_status::setup_save_step,
            setup_status::setup_relaunch,
            practice::setup_practice_armed,
            features::app_features,
            commands::apply_custom_hotkey,
            commands::cancel_custom_hotkey,
            commands::open_models_page,
            commands::open_privacy,
            commands::prime_microphone,
            commands::download_recommended_model,
            commands::close_setup,
            commands::compatibility_paste_state,
            commands::compatibility_paste_set,
            commands::menu_state,
            commands::menu_set_hotkey_mode,
            commands::menu_set_recording_indicator,
            commands::menu_choose_model,
            commands::menu_model_from_file,
            commands::menu_remove_hotkey,
            commands::menu_record_hotkey,
            commands::menu_change_hotkey,
            commands::hotkey_replace_target,
            commands::remove_pending_hotkey,
            indicator::indicator_state,
            indicator::indicator_level,
            indicator::indicator_stop,
            commands::cancel_dictation,
            commands::recover_dictation,
            commands::retry_dictation,
            commands::menu_reload_config,
            commands::menu_open_setup,
            commands::menu_copy_recent,
            commands::menu_clear_history,
            commands::menu_quit,
            commands::menu_close,
            models::models_state,
            models::models_add_path,
            models::models_pick_file,
            models::models_remove,
            models::models_select,
            models::models_cycle,
            models::summary_model_clear,
            models::summary_model_pick_folder,
            dictionary_commands::dictionary_state,
            dictionary_commands::dictionary_save,
            meeting_cmds::meeting_state,
            meeting_cmds::meeting_start,
            meeting_cmds::meeting_stop,
            meeting_cmds::meeting_list,
            meeting_cmds::meeting_get,
            meeting_cmds::meeting_delete,
            meeting_cmds::meeting_copy,
            meeting_cmds::meeting_open_window,
            meeting_cmds::meeting_summarize,
            meeting_cmds::summary_status,
            meeting_cmds::summary_model_set_path,
            meeting_cmds::summary_model_download,
            meeting_cmds::summary_model_download_state,
            meeting_detect::meeting_detect_state,
            meeting_detect::meeting_detect_set,
            meeting_detect::meeting_detect_never,
            meeting_detect::meeting_prompt_dismiss,
            history_cmds::history_retention,
            history_cmds::history_set_keep_all,
            history_cmds::history_query,
            history_cmds::history_stats,
            history_cmds::history_export,
            history_cmds::history_reveal,
            history_cmds::history_copy_text,
            history_cmds::open_history_window
        ])
        .manage(AppState {
            recorder: audio::Recorder::spawn(),
            sessions: Mutex::new(session::Sessions::default()),
            bindings: Mutex::new(bindings::Bindings::default()),
            engine: Arc::new(Mutex::new(None)),
            phase: Mutex::new(indicator::Phase::Idle),
            engine_ready: AtomicBool::new(false),
            model_generation: AtomicU64::new(0),
            model_status: Mutex::new(None),
            processing: AtomicBool::new(false),
            watched_flags: AtomicU64::new(startup_plan.watched),
            tap_flag: AtomicU64::new(startup_plan.tap_flag),
            pending_replace: Mutex::new(None),
            current_model: Mutex::new(cfg.model.clone()),
            active_model: Mutex::new(cfg.model.clone()),
            cfg: Mutex::new(cfg),
            history_items: Mutex::new(Vec::new()),
            meeting: meeting::Controller::default(),
        })
        .setup(move |app| {
            use locks::MutexExt;
            use tauri::Manager;
            // Meeting detection (and its notification permission) exists only
            // when meeting notes are built in.
            if features::MEETING_NOTES {
                let prompt = app
                    .state::<AppState>()
                    .cfg
                    .lock_recover()
                    .meeting_prompt
                    .clone();
                meeting_detect::spawn(app.handle(), prompt);
            }
            setup::initialize(app, startup_plan)
        })
        .build(tauri::generate_context!());
    let app = match app {
        Ok(app) => app,
        Err(error) => {
            log::error!("error while building Gretchen Flow: {error}");
            std::process::exit(1);
        }
    };
    app.run(|app, event| match event {
        // Keep running with zero windows; only exit via the Quit menu item.
        tauri::RunEvent::ExitRequested { code, api, .. } => {
            log::info!("exit requested (code: {code:?})");
            if code.is_none() {
                api.prevent_exit();
            }
        }
        // Clicking the app icon (Finder/Dock/Launchpad) while it's already
        // running re-opens the standalone window.
        tauri::RunEvent::Reopen { .. } => setup::open_main_window(app),
        tauri::RunEvent::Exit => {
            meeting_cmds::finish_on_exit(app);
            inject::finish_pending_paste();
            log::info!("exiting");
        }
        _ => {}
    });
}
