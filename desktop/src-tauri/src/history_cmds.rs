//! Tauri commands for the History window: paged retrieval, statistics, and export.
//! Reads block on the history owner, so they run as async commands off the main thread.
use crate::history::{self, ExportFormat, Page, Query};
use crate::locks::MutexExt;
use crate::setup::activate_app;
use crate::stats::Stats;
use tauri::{AppHandle, Manager};

#[tauri::command]
pub(crate) fn history_retention(state: tauri::State<'_, crate::AppState>) -> history::Retention {
    state.cfg.lock_recover().history.retention()
}

/// Turn "Keep all history" on or off (off restores the default limit) and apply it.
/// Refused while history saving is off.
#[tauri::command(async)]
pub(crate) fn history_set_keep_all(
    state: tauri::State<'_, crate::AppState>,
    keep_all: bool,
) -> Result<history::Retention, String> {
    let policy = {
        let mut cfg = state.cfg.lock_recover();
        let policy = cfg
            .history
            .with_keep_all(keep_all)
            .ok_or("history saving is off")?;
        cfg.history = policy.clone();
        policy
    };
    let mut disk = crate::config::Config::load();
    disk.history.max_entries = policy.max_entries;
    disk.save();
    history::configure(policy.clone());
    Ok(policy.retention())
}

#[tauri::command(async)]
pub(crate) fn history_query(query: Query) -> Result<Page, String> {
    history::query(only_visible_kinds(query, crate::features::MEETING_NOTES))
}

/// While meeting notes are off, history lists dictations only; saved meetings
/// stay on disk untouched.
fn only_visible_kinds(mut query: Query, meeting_notes: bool) -> Query {
    if !meeting_notes {
        query.kind = Some(history::Kind::Dictation);
    }
    query
}

/// `tz_offset_min`: minutes east of UTC (JavaScript: `-new Date().getTimezoneOffset()`).
#[tauri::command(async)]
pub(crate) fn history_stats(tz_offset_min: i32) -> Result<Stats, String> {
    history::stats(tz_offset_min)
}

/// Export all retained history to a new private file; returns its path.
#[tauri::command(async)]
pub(crate) fn history_export(format: ExportFormat, tz_offset_min: i32) -> Result<String, String> {
    history::export_all(format, tz_offset_min).map(|p| p.to_string_lossy().into_owned())
}

/// Reveal an export this app wrote in Finder. Other paths are refused.
#[tauri::command]
pub(crate) fn history_reveal(path: String) -> Result<(), String> {
    let path = std::path::Path::new(&path);
    let ours = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("greta-flow-history-"))
        && path.is_file();
    if !ours {
        return Err("not a Greta Flow history export".into());
    }
    std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Copy one history entry's text to the clipboard.
#[tauri::command]
pub(crate) fn history_copy_text(text: String) {
    use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
    use objc2_foundation::NSString;
    let pasteboard = NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let ok =
        unsafe { pasteboard.setString_forType(&NSString::from_str(&text), NSPasteboardTypeString) };
    if !ok {
        log::error!("failed to copy history entry to clipboard");
    }
}

/// Open (or focus) the History & stats window.
#[tauri::command]
pub(crate) fn open_history_window(app: AppHandle) {
    activate_app();
    if let Some(window) = app.get_webview_window("history") {
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    let result = tauri::WebviewWindowBuilder::new(
        &app,
        "history",
        tauri::WebviewUrl::App("history.html".into()),
    )
    .title("Greta Flow — History")
    .inner_size(560.0, 680.0)
    .min_inner_size(380.0, 420.0)
    .title_bar_style(tauri::TitleBarStyle::Overlay)
    .hidden_title(true)
    .focused(true)
    .center()
    .build();
    match result {
        Ok(window) => {
            let _ = window.show();
            let _ = window.set_focus();
        }
        Err(e) => log::error!("couldn't open history window: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Kind;

    #[test]
    fn hidden_meeting_notes_limit_history_to_dictations() {
        for kind in [None, Some(Kind::Dictation), Some(Kind::Meeting)] {
            let query = Query {
                kind,
                ..Query::default()
            };
            assert_eq!(
                only_visible_kinds(query.clone(), false).kind,
                Some(Kind::Dictation)
            );
            assert_eq!(only_visible_kinds(query, true).kind, kind);
        }
    }
}
