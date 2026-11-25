//! Startup, model lifecycle, permissions and existing window builders.
use crate::hotkey::{install_shortcuts, register_binding, spawn_fn_listener};
use crate::locks::MutexExt;
use crate::setup_status;
use crate::tray::{refresh_menu, set_tray_state, TrayState, ICON_APP};
use crate::{bindings, config, engine, history, model, AppState};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::{AppHandle, Manager};

/// The model recommended to first-time users (best accuracy/size balance).
pub(crate) const RECOMMENDED_MODEL: &str = config::DEFAULT_MODEL;

/// Hugging Face page listing every downloadable ggml whisper.cpp model.
pub(crate) const MODELS_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/tree/main";

pub(crate) fn set_model(app: &AppHandle, name: &str) {
    // Reject anything that isn't an absolute path to a local model file or a
    // valid ggml model name, before it's persisted or used to build a URL/path.
    if !name.starts_with('/') && !model::is_valid_model_name(name) {
        log::error!("ignoring invalid model name: {name:?}");
        return;
    }
    let state = app.state::<AppState>();
    let (previous, generation, reuse_active) = {
        let mut current = state.current_model.lock_recover();
        let previous = state.active_model.lock_recover().clone();
        let (generation, reuse_active) = select_model(
            &mut current,
            &previous,
            state.engine_ready.load(Ordering::SeqCst),
            &state.model_generation,
            name,
        );
        (previous, generation, reuse_active)
    };
    let mut cfg = config::Config::load();
    cfg.model = name.to_string();
    cfg.save();
    if reuse_active {
        state.cfg.lock_recover().model = name.to_string();
        setup_status::phase(app, generation, name, "ready");
        set_tray_state(app, TrayState::Idle);
        refresh_menu(app);
        return;
    }
    setup_status::phase(app, generation, name, "queued");
    refresh_menu(app);

    let app = app.clone();
    let name = name.to_string();
    std::thread::spawn(move || {
        set_tray_state(&app, TrayState::Downloading);
        let loaded = setup_status::load(&app, &cfg, generation);
        let state = app.state::<AppState>();
        let mut engine_slot = state.engine.lock_recover();
        let mut current = state.current_model.lock_recover();
        if state.model_generation.load(Ordering::SeqCst) != generation {
            return;
        }
        match loaded {
            Ok(engine) => {
                *engine_slot = Some(engine);
                *state.active_model.lock_recover() = cfg.model.clone();
                *state.cfg.lock_recover() = cfg.clone();
                state.engine_ready.store(true, Ordering::SeqCst);
                setup_status::phase(&app, generation, &cfg.model, "ready");
                log::info!("switched model to {name}");
            }
            Err(e) => {
                setup_status::publish(
                    &app,
                    generation,
                    &cfg.model,
                    model::Progress::phase("failed"),
                    Some(e.clone()),
                );
                log::error!("model switch to {name} failed, keeping {previous}: {e}");
                *current = previous.clone();
                let mut cfg = config::Config::load();
                cfg.model = previous;
                cfg.save();
            }
        }
        drop(current);
        drop(engine_slot);
        // Reflect the result: ready, or still no model.
        let idle = if state.engine_ready.load(Ordering::SeqCst) {
            TrayState::Idle
        } else {
            TrayState::NeedsModel
        };
        set_tray_state(&app, idle);
        refresh_menu(&app);
    });
}

/// Open (or focus) the small "press your shortcut" recorder window.
/// On startup, ask macOS for Accessibility + Microphone so Greta Flow shows
/// up in those Privacy lists (to be toggled on) instead of only appearing after
/// the first dictation. Input Monitoring already self-registers via the Fn tap.
pub(crate) fn request_startup_permissions(_app: &AppHandle) {
    prompt_accessibility();
    request_microphone();
}

/// Ask macOS for microphone access via the canonical API. This registers the
/// app under Privacy ▸ Microphone and shows the prompt (when "not determined"),
/// and is a no-op once already granted/denied.
pub(crate) fn request_microphone() {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, Bool};
    use objc2_foundation::NSString;
    #[link(name = "AVFoundation", kind = "framework")]
    extern "C" {
        static AVMediaTypeAudio: *const NSString;
    }
    let Some(cls) = AnyClass::get(c"AVCaptureDevice") else {
        log::warn!("AVCaptureDevice unavailable; cannot request microphone");
        return;
    };
    let Some(media) = (unsafe { AVMediaTypeAudio.as_ref() }) else {
        return;
    };
    // requestAccess copies the block, so the RcBlock can drop after this call.
    let handler = RcBlock::new(|granted: Bool| {
        log::info!(
            "microphone access {}",
            if granted.as_bool() {
                "granted"
            } else {
                "denied"
            }
        );
    });
    let _: () =
        unsafe { msg_send![cls, requestAccessForMediaType: media, completionHandler: &*handler] };
}

/// Trigger the Accessibility trust prompt, which also lists the app under
/// Privacy ▸ Accessibility. No-op once already trusted.
pub(crate) fn prompt_accessibility() {
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::string::{CFString, CFStringRef};
    #[link(name = "ApplicationServices", kind = "framework")]
    extern "C" {
        fn AXIsProcessTrusted() -> bool;
        fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> bool;
        static kAXTrustedCheckOptionPrompt: CFStringRef;
    }
    unsafe {
        if AXIsProcessTrusted() {
            return;
        }
        let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt);
        let opts = CFDictionary::from_CFType_pairs(&[(
            key.as_CFType(),
            CFBoolean::true_value().as_CFType(),
        )]);
        AXIsProcessTrustedWithOptions(opts.as_concrete_TypeRef());
    }
}

pub(crate) fn open_hotkey_window(app: &AppHandle) {
    activate_app();
    if let Some(window) = app.get_webview_window("hotkey") {
        let _ = window.set_focus();
        return;
    }
    let result = tauri::WebviewWindowBuilder::new(
        app,
        "hotkey",
        tauri::WebviewUrl::App("hotkey.html".into()),
    )
    .title("Set Hotkey — Greta Flow")
    .inner_size(380.0, 230.0)
    .resizable(false)
    .always_on_top(true)
    .build();
    if let Err(e) = result {
        log::error!("couldn't open hotkey window: {e}");
    }
}

/// Activate the app so panels (file dialogs) center on screen — without
/// this, an accessory app's dialogs appear in odd positions.
pub(crate) fn activate_app() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    if let Some(mtm) = MainThreadMarker::new() {
        let ns_app = NSApplication::sharedApplication(mtm);
        #[allow(deprecated)]
        ns_app.activateIgnoringOtherApps(true);
    }
}

/// Set the Dock icon to the Greta artwork at runtime, so it's never the
/// generic executable icon (e.g. in dev builds, or before the bundle icon
/// is associated). Main thread only.
pub(crate) fn set_dock_icon() {
    use objc2::{AllocAnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let data = NSData::with_bytes(ICON_APP);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        let ns_app = NSApplication::sharedApplication(mtm);
        unsafe { ns_app.setApplicationIconImage(Some(&image)) };
    }
}

/// Native, screen-centered open panel for choosing a speech-model file from
/// anywhere on disk. Runs on the main thread (where menu events and window
/// commands fire) so the modal panel can present and center correctly.
pub(crate) fn choose_model_file() -> Option<String> {
    choose_path(false)
}

pub(crate) fn choose_summary_folder() -> Option<String> {
    choose_path(true)
}

fn choose_path(folder: bool) -> Option<String> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{NSArray, NSString};

    activate_app();
    let Some(mtm) = MainThreadMarker::new() else {
        log::error!("model picker must run on the main thread");
        return None;
    };

    let panel = NSOpenPanel::openPanel(mtm);
    panel.setCanChooseFiles(!folder);
    panel.setCanChooseDirectories(folder);
    panel.setAllowsMultipleSelection(false);
    if !folder {
        let exts = NSArray::from_retained_slice(&[NSString::from_str("bin")]);
        #[allow(deprecated)] // setAllowedContentTypes needs UTType; extensions are simpler here
        panel.setAllowedFileTypes(Some(&exts));
    }
    panel.center();

    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    let url = panel.URLs().firstObject()?;
    url.path().map(|path| path.to_string())
}

/// Tray "Model from File…": add the chosen file to the model list and use it.
pub(crate) fn pick_model_file(app: &AppHandle) {
    if let Some(path) = choose_model_file() {
        if let Err(e) = crate::models::register_and_select(app, &path) {
            log::error!("model file rejected: {e}");
        }
    }
}

pub(crate) fn open_url(url: &str) {
    #[cfg(target_os = "macos")]
    if let Err(e) = std::process::Command::new("open").arg(url).spawn() {
        log::error!("couldn't open {url}: {e}");
    }
}

/// show()/set_focus() after centering it.
pub(crate) fn open_main_window(app: &AppHandle) {
    open_main_window_at(app, None);
}

/// Open (or focus) the main window, optionally on one section ("history",
/// "dictionary", …). Unknown names fall back to HOME in the window itself.
/// Creation-time defaults for the main window. Applied only when the window
/// is built, so a user's own resizing persists for the window's lifetime.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MainWindowSpec {
    pub width: f64,
    pub height: f64,
    pub min_width: f64,
    pub min_height: f64,
    pub resizable: bool,
    pub always_on_top: bool,
}

pub(crate) const MAIN_WINDOW_SPEC: MainWindowSpec = MainWindowSpec {
    // The captain's chosen starting size for every build: the logical size of
    // the window they were using, measured 2026-11-25 (631 x 520 points).
    width: 631.0,
    height: 520.0,
    min_width: 420.0,
    min_height: 520.0,
    resizable: true,
    always_on_top: true,
};

/// What opening the main window should do, decided without a Tauri runtime.
/// `ShowExisting` deliberately carries no size or position so a user's own
/// resizing is never undone.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum MainWindowPlan {
    Create { spec: MainWindowSpec, url: String },
    ShowExisting { emit_view: Option<String> },
}

/// The user's last main-window size, in logical points. Size only: the window
/// is still centered on open, and no position is stored.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct WindowSize {
    pub width: f64,
    pub height: f64,
}

/// Larger than any display; anything bigger (or not finite) is not a size the
/// user chose, so the default is used instead.
const MAX_WINDOW_EDGE: f64 = 16384.0;

impl MainWindowSpec {
    /// This spec at a remembered size, held to the minimums. An unusable
    /// remembered size leaves the default untouched.
    fn with_size(self, size: Option<WindowSize>) -> Self {
        let usable = |v: f64| v.is_finite() && v > 0.0 && v <= MAX_WINDOW_EDGE;
        match size {
            Some(WindowSize { width, height }) if usable(width) && usable(height) => Self {
                width: width.max(self.min_width),
                height: height.max(self.min_height),
                ..self
            },
            _ => self,
        }
    }
}

/// Stored beside config.json, so each build identity keeps its own size.
fn window_size_path() -> std::path::PathBuf {
    config::config_path().with_file_name("main-window.json")
}

fn read_window_size(path: &std::path::Path) -> Option<WindowSize> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_window_size(path: &std::path::Path, size: WindowSize) -> Result<(), String> {
    std::fs::create_dir_all(path.parent().ok_or("missing window size directory")?)
        .map_err(|e| e.to_string())?;
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, serde_json::to_vec(&size).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    std::fs::rename(temp, path).map_err(|e| e.to_string())
}

pub(crate) fn main_window_plan(
    existing: bool,
    view: Option<&str>,
    remembered: Option<WindowSize>,
) -> MainWindowPlan {
    if existing {
        return MainWindowPlan::ShowExisting {
            emit_view: view.map(str::to_string),
        };
    }
    let url = match view {
        Some(view) if view.bytes().all(|b| b.is_ascii_lowercase()) => {
            format!("menu.html#{view}")
        }
        _ => "menu.html".to_string(),
    };
    MainWindowPlan::Create {
        spec: MAIN_WINDOW_SPEC.with_size(remembered),
        url,
    }
}

pub(crate) fn open_main_window_at(app: &AppHandle, view: Option<&str>) {
    use tauri::Emitter;
    activate_app();
    let existing = app.get_webview_window("main");
    let remembered = existing
        .is_none()
        .then(|| read_window_size(&window_size_path()))
        .flatten();
    let (spec, page) = match main_window_plan(existing.is_some(), view, remembered) {
        MainWindowPlan::ShowExisting { emit_view } => {
            if let Some(window) = existing {
                let _ = window.show();
                let _ = window.set_focus();
                if let Some(view) = emit_view {
                    let _ = window.emit("show-view", view);
                }
            }
            return;
        }
        MainWindowPlan::Create { spec, url } => (spec, url),
    };
    // Native window with an overlay (transparent) title bar: keeps the dark
    // themed look while giving real traffic-light controls (close / minimize /
    // fullscreen) and native title-bar dragging.
    let result = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App(page.into()))
        .title("Greta Flow")
        .inner_size(spec.width, spec.height)
        .min_inner_size(spec.min_width, spec.min_height)
        .resizable(spec.resizable)
        .always_on_top(spec.always_on_top)
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true)
        .focused(true)
        .build();
    match result {
        Ok(window) => {
            let _ = window.center();
            let _ = window.show();
            let _ = window.set_focus();
            remember_window_size(&window);
        }
        Err(e) => log::error!("couldn't open main window: {e}"),
    }
}

/// Track the window's logical size while it is open (not fullscreen or
/// minimized) and store the last one when it closes, so the next window,
/// in this run or after a relaunch, opens at that size.
fn remember_window_size(window: &tauri::WebviewWindow) {
    let last = Arc::new(std::sync::Mutex::new(None::<WindowSize>));
    let tracked = window.clone();
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::Resized(size) => {
            let normal = !tracked.is_fullscreen().unwrap_or(false)
                && !tracked.is_minimized().unwrap_or(false);
            if normal && size.width > 0 && size.height > 0 {
                if let Ok(scale) = tracked.scale_factor() {
                    let logical = size.to_logical::<f64>(scale);
                    *last.lock_recover() = Some(WindowSize {
                        width: logical.width,
                        height: logical.height,
                    });
                }
            }
        }
        tauri::WindowEvent::CloseRequested { .. } | tauri::WindowEvent::Destroyed => {
            if let Some(size) = last.lock_recover().take() {
                if let Err(e) = write_window_size(&window_size_path(), size) {
                    log::warn!("couldn't save the window size: {e}");
                }
            }
        }
        _ => {}
    });
}

pub(crate) fn show_setup(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || open_setup_window(&handle));
}

/// Open (or focus) the setup window explaining how to download a model and
/// grant permissions.
pub(crate) fn open_setup_window(app: &AppHandle) {
    activate_app();
    if let Some(window) = app.get_webview_window("setup") {
        let _ = window.set_focus();
        return;
    }
    let result =
        tauri::WebviewWindowBuilder::new(app, "setup", tauri::WebviewUrl::App("setup.html".into()))
            .title("Welcome to Greta Flow")
            .inner_size(520.0, 580.0)
            .resizable(false)
            .center()
            .build();
    if let Err(e) = result {
        log::error!("couldn't open setup window: {e}");
    }
}

/// Load the configured model at launch only when already on disk.
/// A missing model opens setup; startup never auto-downloads.
pub(crate) fn load_engine_async(app: AppHandle) {
    let generation = {
        let state = app.state::<AppState>();
        let _current = state.current_model.lock_recover();
        state.model_generation.fetch_add(1, Ordering::SeqCst) + 1
    };
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let cfg = state.cfg.lock_recover().clone();

        let available = if cfg.model.is_empty() {
            false
        } else if cfg.model.starts_with('/') {
            std::path::Path::new(&cfg.model).exists()
        } else {
            model::model_path(&cfg.model).exists()
        };
        if !available {
            setup_status::phase(&app, generation, &cfg.model, "needs_model");
            log::info!("no model downloaded yet; opening setup");
            set_tray_state(&app, TrayState::NeedsModel);
            show_setup(&app);
            return;
        }

        set_tray_state(&app, TrayState::Downloading);
        let loaded = setup_status::load(&app, &cfg, generation);
        let mut engine_slot = state.engine.lock_recover();
        let current = state.current_model.lock_recover();
        if state.model_generation.load(Ordering::SeqCst) != generation {
            return;
        }
        match loaded {
            Ok(engine) => {
                *engine_slot = Some(engine);
                *state.active_model.lock_recover() = cfg.model.clone();
                state.engine_ready.store(true, Ordering::SeqCst);
                setup_status::phase(&app, generation, &cfg.model, "ready");
                log::info!("engine ready (model: {})", cfg.model);
                set_tray_state(&app, TrayState::Idle);
            }
            Err(e) => {
                setup_status::publish(
                    &app,
                    generation,
                    &cfg.model,
                    model::Progress::phase("failed"),
                    Some(e.clone()),
                );
                log::error!("engine load failed: {e}");
                set_tray_state(&app, TrayState::Error);
            }
        }
        drop(current);
        drop(engine_slot);
        // Update the menu/window now that the engine state has settled.
        refresh_menu(&app);
    });
}

/// Force-reload the transcription engine from the current config, keeping the
/// existing engine until the new one is ready. Picks up model and
/// transcription-setting changes (language, vocabulary, punctuation, etc.).
pub(crate) fn reload_engine(app: AppHandle, cfg: config::Config, generation: u64) {
    let model = cfg.model.clone();
    setup_status::phase(&app, generation, &model, "queued");
    std::thread::spawn(move || {
        set_tray_state(&app, TrayState::Downloading);
        let loaded = setup_status::load(&app, &cfg, generation);
        let state = app.state::<AppState>();
        let mut engine_slot = state.engine.lock_recover();
        let current = state.current_model.lock_recover();
        if state.model_generation.load(Ordering::SeqCst) != generation {
            return;
        }
        match loaded {
            Ok(engine) => {
                *engine_slot = Some(engine);
                *state.active_model.lock_recover() = cfg.model.clone();
                state.engine_ready.store(true, Ordering::SeqCst);
                setup_status::phase(&app, generation, &cfg.model, "ready");
                log::info!("engine reloaded (model: {model})");
            }
            Err(e) => {
                setup_status::publish(
                    &app,
                    generation,
                    &cfg.model,
                    model::Progress::phase("failed"),
                    Some(e.clone()),
                );
                log::error!("engine reload failed, keeping current engine: {e}");
            }
        }
        drop(current);
        drop(engine_slot);
        set_tray_state(&app, TrayState::Idle);
    });
}

/// Menu action: re-read config.json and apply everything live — hotkey,
/// icon theme, model, and transcription settings — without restarting.
pub(crate) fn reload_config(app: &AppHandle) {
    let mut fresh = config::Config::load();
    history::configure(fresh.history.clone());
    let state = app.state::<AppState>();

    // Re-register the shortcuts if they changed.
    let current = state.shortcuts.lock_recover().clone();
    let old = state.cfg.lock_recover().clone();
    if fresh.shortcuts != current
        || fresh.cancel_shortcut != old.cancel_shortcut
        || fresh.retry_shortcut != old.retry_shortcut
        || fresh.recovery_shortcut != old.recovery_shortcut
    {
        if let Err(e) = install_shortcuts(app, &fresh) {
            log::error!("reload config: {e}");
            // Keep the live snapshot honest; the invalid file can be corrected
            // and retried on the next reload without losing working shortcuts.
            fresh.shortcuts = current;
            fresh.cancel_shortcut = old.cancel_shortcut;
            fresh.retry_shortcut = old.retry_shortcut;
            fresh.recovery_shortcut = old.recovery_shortcut;
        }
    }

    // Swap in the new config (covers hotkey_mode and any future fields).
    let generation = {
        let mut current = state.current_model.lock_recover();
        let generation = reload_generation(
            &state.model_generation,
            &current,
            &state.active_model.lock_recover(),
            &fresh.model,
        );
        *current = fresh.model.clone();
        *state.cfg.lock_recover() = fresh.clone();
        generation
    };

    refresh_menu(app);
    log::info!("config reloaded");

    // Formatting and recognition settings use per-session snapshots; only a
    // model change needs new weights.
    if let Some(generation) = generation {
        reload_engine(app.clone(), fresh, generation);
    }
}

pub(crate) fn initialize(
    app: &mut tauri::App,
    startup_plan: bindings::Plan,
) -> Result<(), Box<dyn std::error::Error>> {
    // Regular app: appears in the Dock (clicking it opens the window),
    // and also keeps a menu-bar tray icon for recording status.
    #[cfg(target_os = "macos")]
    {
        app.set_activation_policy(tauri::ActivationPolicy::Regular);
        set_dock_icon();
    }

    let (tick_tx, tick_rx) = std::sync::mpsc::sync_channel(1);
    let recovery_app = app.handle().clone();
    std::thread::spawn(move || {
        let mut recovery = crate::maintenance::Recovery::default();
        let mut last_worker: Option<std::sync::Weak<crate::parakeet::Engine>> = None;
        for () in tick_rx {
            let state = recovery_app.state::<AppState>();
            if state.recording.load(Ordering::SeqCst) || state.processing.load(Ordering::SeqCst) {
                continue;
            }
            let engine = match state.engine.try_lock() {
                Ok(engine) => engine,
                Err(std::sync::TryLockError::WouldBlock) => continue,
                Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                    log::warn!("recovering poisoned engine slot");
                    state.engine.clear_poison();
                    poisoned.into_inner()
                }
            };
            let worker = engine.as_ref().and_then(engine::Engine::maintenance_worker);
            drop(engine); // Model swaps must not wait for a slow helper restart.
            if let Some(worker) = worker {
                let current = Arc::downgrade(&worker);
                if last_worker.as_ref().is_none_or(|old| !old.ptr_eq(&current)) {
                    // A new instance was installed after a model load. Do not
                    // carry a failed old helper's cooldown into the new one.
                    recovery.succeeded();
                    last_worker = Some(current);
                }
                if !recovery.due(
                    state.model_generation.load(Ordering::SeqCst),
                    std::time::Instant::now(),
                ) {
                    continue;
                }
                match worker.ensure_ready() {
                    Ok(()) => recovery.succeeded(),
                    Err(error) => {
                        let delay = recovery.failed(std::time::Instant::now());
                        log::warn!(
                            "idle helper recovery failed; retry in {}s: {error}",
                            delay.as_secs()
                        );
                    }
                }
            }
        }
    });
    let expiry_app = app.handle().clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(5));
        expiry_app
            .state::<AppState>()
            .sessions
            .lock_repair(|sessions| sessions.cancel())
            .expire();
        // Reuse the expiry timer, but a helper timeout must never delay audio
        // expiration. At most one tick queues behind an in-progress restart.
        let _ = tick_tx.try_send(());
    });
    crate::tray::initialize(app.handle())?;

    // Optional malformed, colliding, or unavailable recovery controls
    // must not prevent the application (or its dictation key) starting.
    {
        let state = app.state::<AppState>();
        let mut bindings = state.bindings.lock_recover();
        let dispatch = bindings.dispatch.clone();
        bindings.startup(&startup_plan, |shortcut| {
            register_binding(app.handle(), shortcut, dispatch.clone())
        });
    }
    spawn_fn_listener(app.handle().clone());

    // Proactively ask for Accessibility + Microphone so the app shows up
    // in those Privacy lists for the user to toggle on, rather than only
    // appearing after first use.
    request_startup_permissions(app.handle());

    // Reopen setup at launch only when its own Relaunch button asked for it.
    // A missing model still opens setup from load_engine_async.
    if setup_status::take_relaunch_request() {
        open_setup_window(app.handle());
    }
    load_engine_async(app.handle().clone());
    Ok(())
}

// Every explicit selection supersedes pending work, even when it returns to the
// working engine. Requested/current is not evidence that an engine loaded.
fn select_model(
    current: &mut String,
    active: &str,
    ready: bool,
    generation: &std::sync::atomic::AtomicU64,
    name: &str,
) -> (u64, bool) {
    *current = name.into();
    (
        generation.fetch_add(1, Ordering::SeqCst) + 1,
        ready && active == name,
    )
}

fn reload_generation(
    generation: &std::sync::atomic::AtomicU64,
    current: &str,
    active: &str,
    next: &str,
) -> Option<u64> {
    // A changed request must also supersede a pending switch back to a model
    // that happens to still be active. A failed load remains retryable.
    (next != current || next != active).then(|| generation.fetch_add(1, Ordering::SeqCst) + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn failed_reload_can_retry_and_returning_to_active_supersedes_pending_work() {
        let generation = AtomicU64::new(4);
        let mut current = "failed".to_string();
        let (retry, reuse) = select_model(&mut current, "working", true, &generation, "failed");
        assert_eq!(retry, 5);
        assert!(!reuse);
        let (back, reuse) = select_model(&mut current, "working", true, &generation, "working");
        assert_eq!(back, 6);
        assert!(reuse);
        assert_eq!(current, "working");
        assert_ne!(retry, generation.load(Ordering::SeqCst));
        let (_, reuse) = select_model(&mut current, "working", false, &generation, "working");
        assert!(!reuse);
    }

    #[test]
    fn unchanged_config_does_not_supersede_startup() {
        let generation = AtomicU64::new(1);
        assert_eq!(
            reload_generation(&generation, "model", "model", "model"),
            None
        );
        assert_eq!(generation.load(Ordering::SeqCst), 1);
        assert_eq!(
            reload_generation(&generation, "pending", "model", "model"),
            Some(2)
        );
        assert_eq!(generation.load(Ordering::SeqCst), 2);
    }
}

#[cfg(test)]
mod main_window_spec_tests {
    use super::{main_window_plan, MainWindowPlan, MAIN_WINDOW_SPEC};

    #[test]
    fn new_window_is_created_at_the_measured_default_floating_and_resizable() {
        // Oracle: the captain's measured default (631 x 520, floating, resizable, min 420 x 520).
        match main_window_plan(false, None, None) {
            MainWindowPlan::Create { spec, url } => {
                assert_eq!((spec.width, spec.height), (631.0, 520.0));
                assert_eq!((spec.min_width, spec.min_height), (420.0, 520.0));
                assert!(spec.always_on_top && spec.resizable);
                assert_eq!(url, "menu.html");
            }
            other => panic!("expected Create, got {other:?}"),
        }
    }

    #[test]
    fn new_window_url_carries_only_valid_view_names() {
        let url = |v| match main_window_plan(false, Some(v), None) {
            MainWindowPlan::Create { url, .. } => url,
            other => panic!("expected Create, got {other:?}"),
        };
        assert_eq!(url("history"), "menu.html#history");
        assert_eq!(url("History"), "menu.html");
        assert_eq!(url("a#b"), "menu.html");
    }

    #[test]
    fn existing_window_is_shown_without_resizing() {
        assert_eq!(
            main_window_plan(true, None, None),
            MainWindowPlan::ShowExisting { emit_view: None }
        );
        assert_eq!(
            main_window_plan(true, Some("meetings"), None),
            MainWindowPlan::ShowExisting {
                emit_view: Some("meetings".to_string())
            }
        );
    }

    #[test]
    fn no_build_config_declares_its_own_window_size() {
        // Release, test and compatibility builds all get the main window from
        // MAIN_WINDOW_SPEC; none of their Tauri configs predeclares windows.
        for (name, conf) in [
            ("tauri.conf.json", include_str!("../tauri.conf.json")),
            (
                "tauri.test.conf.json",
                include_str!("../tauri.test.conf.json"),
            ),
            (
                "tauri.compatpaste.conf.json",
                include_str!("../tauri.compatpaste.conf.json"),
            ),
        ] {
            let conf: serde_json::Value = serde_json::from_str(conf).unwrap();
            let windows = &conf["app"]["windows"];
            assert!(
                windows.is_null() || windows.as_array().is_some_and(|w| w.is_empty()),
                "{name} declares windows"
            );
        }
    }

    #[test]
    fn main_window_defaults_match_measured_floating_size() {
        // Oracle: the captain's measured size (631 x 520 logical points), floating.
        // Checked through the plan a new window is created from.
        let MainWindowPlan::Create { spec, .. } = main_window_plan(false, None, None) else {
            panic!("a new main window is created when none exists");
        };
        assert_eq!(spec, MAIN_WINDOW_SPEC);
        assert_eq!(spec.width, 631.0);
        assert_eq!(spec.height, 520.0);
        assert!(spec.always_on_top);
        assert!(spec.resizable);
    }

    #[test]
    fn history_meetings_and_models_follow_the_build_storage_identity() {
        // Config/model separation itself is covered in config.rs; this adds the
        // redesigned UI's history/stats and meeting stores.
        use std::path::PathBuf;
        let storage = crate::config::storage_name();
        let data = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
        assert_eq!(
            crate::history::history_path(),
            data.join(storage).join("history.jsonl")
        );
        assert_eq!(
            crate::meeting::meetings_dir(),
            data.join(storage).join("meetings")
        );
        assert!(crate::model::model_path("parakeet-tdt-0.6b-v2")
            .starts_with(crate::config::models_dir()));
        if cfg!(feature = "compatpaste-build") {
            assert_eq!(storage, "gretchen-flow-compatpaste");
            for shared in ["gretchen-flow", "gretchen-flow-test"] {
                assert!(!crate::history::history_path().starts_with(data.join(shared)));
                assert!(!crate::meeting::meetings_dir().starts_with(data.join(shared)));
            }
        }
    }

    #[test]
    fn reopened_window_uses_the_last_size_the_user_chose() {
        let size = |width, height| Some(super::WindowSize { width, height });
        let spec = |remembered| match main_window_plan(false, None, remembered) {
            MainWindowPlan::Create { spec, .. } => spec,
            other => panic!("unexpected plan {other:?}"),
        };
        // First open (nothing stored) keeps the declared default.
        assert_eq!(spec(None), MAIN_WINDOW_SPEC);
        let resized = spec(size(900.0, 720.5));
        assert_eq!((resized.width, resized.height), (900.0, 720.5));
        assert_eq!(
            (resized.min_width, resized.always_on_top, resized.resizable),
            (
                MAIN_WINDOW_SPEC.min_width,
                MAIN_WINDOW_SPEC.always_on_top,
                MAIN_WINDOW_SPEC.resizable
            )
        );
        // Held to the minimums; unusable values fall back to the default.
        let small = spec(size(10.0, 10.0));
        assert_eq!(
            (small.width, small.height),
            (MAIN_WINDOW_SPEC.min_width, MAIN_WINDOW_SPEC.min_height)
        );
        for (w, h) in [
            (f64::NAN, 600.0),
            (600.0, f64::INFINITY),
            (0.0, 600.0),
            (1e9, 600.0),
        ] {
            assert_eq!(spec(size(w, h)), MAIN_WINDOW_SPEC, "{w}x{h}");
        }
        // An open window is shown as it is: no size is applied.
        assert_eq!(
            main_window_plan(true, None, size(900.0, 720.0)),
            MainWindowPlan::ShowExisting { emit_view: None }
        );
    }

    #[test]
    fn window_size_round_trips_through_its_file() {
        let dir = std::env::temp_dir().join(format!(
            "gf-window-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        let path = dir.join("main-window.json");
        assert_eq!(super::read_window_size(&path), None);
        let size = super::WindowSize {
            width: 812.0,
            height: 700.0,
        };
        super::write_window_size(&path, size).unwrap();
        assert_eq!(super::read_window_size(&path), Some(size));
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(super::read_window_size(&path), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn main_window_minimum_fits_within_default() {
        let MainWindowPlan::Create { spec, .. } = main_window_plan(false, None, None) else {
            panic!("a new main window is created when none exists");
        };
        assert!(spec.min_width <= spec.width);
        assert!(spec.min_height <= spec.height);
    }
}
