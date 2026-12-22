//! Capture, recognition and one-shot delivery of a dictation session.
use crate::history;
use crate::indicator::{self, Phase};
use crate::locks::MutexExt;
use crate::setup::show_setup;
use crate::tray::{refresh_menu, set_tray_state, TrayState};
use crate::{audio, inject, metrics, session, streaming, AppState};
use std::sync::atomic::Ordering;
use tauri::{AppHandle, Manager};

pub(crate) fn start_recording(app: &AppHandle, mode: crate::hotkey::Mode) {
    let state = app.state::<AppState>();
    if state.processing.load(Ordering::SeqCst) || state.is_recording() {
        return;
    }
    if state.meeting.is_active() {
        log::info!("dictation is unavailable while a meeting is recording");
        return;
    }
    if !state.engine_ready.load(Ordering::SeqCst) {
        let phase = crate::setup_status::current_phase(app);
        if crate::setup_status::setup_needed_for_unready_engine(phase.as_deref()) {
            log::warn!("no model loaded; opening setup");
            show_setup(app);
        } else {
            log::info!("speech model is still loading; dictation is not ready yet");
        }
        return;
    }
    let mut snapshot = state.cfg.lock_recover().clone();
    snapshot.hotkey_mode = mode.as_str().into();
    // Bind tap mode to the foreground process before scheduling any UI or AX
    // work. A delayed capture must never redirect the paragraph to another app.
    let tap_pid = (snapshot.hotkey_mode != "hold").then(inject::frontmost_pid);
    let compatibility = inject::Compatibility::at_key_down(snapshot.compatibility_paste());
    let (context_tx, context_rx) = std::sync::mpsc::channel();
    let (config_tx, config_rx) = std::sync::mpsc::channel();
    let (id, opened) = {
        let mut sessions = state.sessions.lock_repair(|sessions| sessions.cancel());
        // Meetings reserve their slot under this same lock.
        if state.meeting.is_active()
            || state.processing.load(Ordering::SeqCst)
            || state.is_recording()
        {
            return;
        }
        let id = sessions.begin();
        let Some(job) = sessions.get(id) else {
            return;
        };
        *state.phase.lock_recover() = Phase::started(id, &snapshot.hotkey_mode);
        job.cfg = snapshot.for_app(None);
        job.pending_context = Some(context_rx);
        // Queue microphone start before any potentially slow Accessibility calls.
        let sink = if snapshot.streaming {
            let (input, worker) = if snapshot.app_profiles.is_empty() {
                streaming::Worker::spawn(state.engine.clone(), job.cfg.clone())
            } else {
                streaming::Worker::spawn_pending(state.engine.clone(), config_rx)
            };
            job.stream = Some(worker);
            Some(input)
        } else {
            None
        };
        (id, state.recorder.start_dictation(sink))
    };
    log::debug!("dictation recording start queued");
    // Queue the indicator before AX queries can occupy the main thread.
    indicator::publish(app);
    set_tray_state(app, TrayState::Recording);
    let capture_app = app.clone();
    std::thread::spawn(move || {
        let practice_app = capture_app.clone();
        let target = match inject::on_main_thread(&capture_app, move || {
            // The onboarding practice step is checked first and never queries
            // Accessibility; everything else uses the external capture.
            let mut target = match crate::practice::capture(&practice_app) {
                Some(practice) => practice,
                None => inject::Target::capture(compatibility)?,
            };
            // Tap dictations are long: deliver to the captured field even if
            // focus moved meanwhile (Accessibility route only; paste and
            // keystroke routes still require the same foreground app).
            target.follow_focus = tap_pid.is_none();
            // The focused field may belong to a helper process, so compare the
            // foreground process, not the field's owner.
            if tap_pid.is_some_and(|pid| pid != inject::frontmost_pid()) {
                return Err("Destination changed since key-down; use recovery text".into());
            }
            Ok(target)
        }) {
            Ok(target) => Some(target),
            Err(error) => {
                log::warn!("dictation destination capture failed: {error}");
                None
            }
        };
        let bundle = target
            .as_ref()
            .and_then(|t| {
                objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(t.pid)
            })
            .and_then(|a| a.bundleIdentifier())
            .map(|s| s.to_string());
        let cfg = snapshot.for_app(bundle.as_deref());
        let context = session::CaptureContext {
            target,
            cfg: cfg.clone(),
            completed: std::time::Instant::now(),
            bundle,
        };
        let _ = context_tx.send(context);
        let _ = config_tx.send(cfg);
        if !matches!(opened.recv(), Ok(Ok(_))) {
            // A late error cannot dismiss the next session or undo a stop.
            let state = capture_app.state::<AppState>();
            let mut sessions = state.sessions.lock_repair(|sessions| sessions.cancel());
            if sessions.id() == Some(id) && state.is_recording() {
                sessions.cancel();
                *state.phase.lock_recover() = Phase::Idle;
                drop(sessions);
                indicator::publish(&capture_app);
                set_tray_state(&capture_app, TrayState::Error);
            }
        }
    });
}

pub(crate) fn stop_and_transcribe(app: &AppHandle, expected: Phase) {
    let release = std::time::Instant::now();
    let state = app.state::<AppState>();
    // Serialize start/stop commands with session changes; never wait for the
    // microphone or Accessibility on the hotkey callback.
    let (id, recording) = {
        let mut sessions = state.sessions.lock_repair(|sessions| sessions.cancel());
        let mut phase = state.phase.lock_recover();
        if !phase.recording() || *phase != expected {
            return;
        }
        state.processing.store(true, Ordering::SeqCst);
        *phase = match expected {
            Phase::Recording { id } => Phase::Transcribing { id },
            _ => Phase::Idle,
        };
        drop(phase);
        let id = sessions.id().unwrap_or(0);
        let recording = state.recorder.stop_async();
        sessions.resolve_capture(id, release);
        (id, recording)
    };
    log::debug!("dictation release accepted; microphone stop queued");
    indicator::publish(app);
    set_tray_state(app, TrayState::Transcribing);
    let app = app.clone();
    std::thread::spawn(move || {
        struct Finished(AppHandle);
        impl Drop for Finished {
            fn drop(&mut self) {
                set_tray_state(&self.0, TrayState::Idle);
                let state = self.0.state::<AppState>();
                *state.phase.lock_recover() = Phase::Idle;
                indicator::publish(&self.0);
                state.processing.store(false, Ordering::SeqCst);
            }
        }
        let _finished = Finished(app.clone());
        let mut timing = metrics::Timing::new(release);
        let recording = match recording.recv_timeout(std::time::Duration::from_secs(5)) {
            Ok(recording) => recording,
            Err(e) => {
                timing.emit("capture_stop_failed");
                log::error!("microphone stop failed: {e}");
                return;
            }
        };
        timing.stage("capture_stop", release);
        timing.speech(recording.last_speech);
        let prep_start = std::time::Instant::now();
        let seconds = recording.samples.len() as f32 / recording.sample_rate as f32;
        if seconds < 0.3 {
            timing.emit("capture_too_short");
            return;
        }
        let audio_ms = recording.samples.len() as u64 * 1000 / u64::from(recording.sample_rate);
        if recording.samples.iter().any(|v| !v.is_finite()) {
            timing.emit("capture_limit_or_invalid_audio");
            return;
        }
        let samples = streaming::prepare(&audio::resample_to_16k(&recording));
        if samples.is_empty() {
            timing.emit("silence");
            return;
        }
        timing.stage("resample_gate_gain", prep_start);
        let state = app.state::<AppState>();
        state
            .sessions
            .lock_repair(|sessions| sessions.cancel())
            .retain_audio(id, &samples);
        state
            .sessions
            .lock_repair(|sessions| sessions.cancel())
            .set_audio_ms(id, audio_ms);
        let cfg = match state
            .sessions
            .lock_repair(|sessions| sessions.cancel())
            .get(id)
        {
            Some(job) => job.cfg.clone(),
            None => return,
        };
        let stream = state
            .sessions
            .lock_repair(|sessions| sessions.cancel())
            .get(id)
            .and_then(|j| j.stream.take());
        let stream_start = std::time::Instant::now();
        let streamed = stream.map(|worker| worker.finish());
        timing.stage("stream_tail_wait", stream_start);
        let result = match streamed {
            Some(Ok(text)) => Ok(text),
            fallback => {
                if fallback.is_some() {
                    timing.stages_ms.insert("whole_clip_fallback_count", 1.);
                }
                if state
                    .sessions
                    .lock_repair(|sessions| sessions.cancel())
                    .get(id)
                    .is_none()
                {
                    return;
                }
                let wait_start = std::time::Instant::now();
                let guard = state.engine.lock_recover();
                timing.stage("engine_wait", wait_start);
                let inference_start = std::time::Instant::now();
                let result = match guard.as_ref() {
                    Some(engine) => engine.transcribe(&samples, &cfg),
                    None => Err("model not loaded".into()),
                };
                timing.stage("recognition_and_format", inference_start);
                result
            }
        };
        timing.mark("release_to_final_text");
        match result {
            Ok(text) if !text.is_empty() => {
                let outcome = deliver_result(&app, id, text, &mut timing);
                timing.emit(outcome);
            }
            Ok(_) => {
                timing.emit("no_speech");
                log::info!("no speech detected");
            }
            Err(e) => {
                timing.emit("recognition_failed");
                log::error!("transcription failed: {e}");
            }
        }
    });
}

// Apply paragraph formatting only to the insertion, keeping the original
// transcript for history and recovery. A retry uses the captured mode too.
fn deliver_transcript(
    sessions: &mut session::Sessions,
    id: u64,
    text: String,
    insert: impl FnOnce(Option<&inject::Target>, &str) -> Result<(), String>,
) -> Result<bool, String> {
    let tap = sessions
        .get(id)
        .is_some_and(|job| job.cfg.hotkey_mode != "hold");
    sessions.deliver(id, text, |target, text| {
        if tap {
            insert(target, &inject::flatten_newlines(text))
        } else {
            insert(target, text)
        }
    })
}

pub(crate) fn deliver_result(
    app: &AppHandle,
    id: u64,
    text: String,
    timing: &mut metrics::Timing,
) -> &'static str {
    let insertion = std::time::Instant::now();
    let handle = app.clone();
    let recovery_text = text.clone();
    let paste = app
        .state::<AppState>()
        .sessions
        .lock_repair(|s| s.cancel())
        .get(id)
        .and_then(|job| job.target.as_ref())
        .is_some_and(inject::Target::sends_unconfirmed);
    if paste {
        crate::clipboard::wait_for_release(crate::clipboard::input_held, std::thread::sleep);
    }
    // Acquire the session lock inside the dispatched task, never while waiting
    // on the main thread. Cancellation and stale-result checks still precede
    // every delivery, including work queued before a cancel/new recording.
    let delivery = inject::on_main_thread(app, move || {
        let state = handle.state::<AppState>();
        let mut sessions = state.sessions.lock_repair(|sessions| sessions.cancel());
        let mut route = None;
        let mut pasted = sessions
            .get(id)
            .and_then(|job| job.target.as_ref())
            .is_some_and(inject::Target::sends_unconfirmed);
        let result = deliver_transcript(&mut sessions, id, text, |target, text| {
            let target = target.ok_or("No safe destination captured; use recovery text")?;
            let mut diag = target.diagnostics();
            let captured = diag.route;
            let inserted = target.insert(text, &mut diag);
            // An unsafe snapshot may have used the captured AX or typing fallback.
            pasted &= inserted.is_ok() && diag.route == captured;
            if pasted {
                let app = handle.clone();
                crate::clipboard::on_unrequested(move || crate::tray::not_pasted(&app, id));
            }
            if let Err(e) = &inserted {
                diag.error = Some(e.clone());
            }
            route = Some(diag.to_json());
            inserted
        });
        let retained = if matches!(result, Ok(false)) {
            None
        } else {
            sessions.take_history(id)
        };
        Ok((result, retained, route, pasted))
    });
    let (result, retained, pasted) = match delivery {
        Ok((result, retained, route, pasted)) => {
            timing.insertion = route;
            (result, retained, pasted)
        }
        Err(e) => {
            // Scheduling failed before delivery. Preserve the result through
            // the same session/history rules without attempting an off-thread write.
            let state = app.state::<AppState>();
            let mut sessions = state.sessions.lock_repair(|sessions| sessions.cancel());
            let result = sessions.deliver(id, recovery_text, |_, _| Err(e));
            let retained = if matches!(result, Ok(false)) {
                None
            } else {
                sessions.take_history(id)
            };
            (result, retained, false)
        }
    };
    // A compatibility paste has no insertion receipt: report it as sent only.
    timing.stage("insertion", insertion);
    if matches!(result, Ok(true)) && !pasted {
        timing.mark("release_to_inserted");
        timing.inserted();
    }
    if let Some(retained) = retained {
        let persistence = std::time::Instant::now();
        history::append_entry(history_entry(retained));
        timing.stage("persistence_enqueue", persistence);
        let handle = app.clone();
        std::thread::spawn(move || refresh_menu(&handle));
    }
    match result {
        Ok(true) if pasted => "compatibility_paste_sent_unconfirmed",
        Ok(true) => "inserted",
        Ok(false) => "cancelled_or_stale",
        Err(e) => {
            log::warn!("{e}");
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || crate::tray::not_pasted(&handle, id));
            "recoverable"
        }
    }
}

/// Build the history entry for a delivered or recoverable dictation. Duration
/// fields are only those measured for this capture.
fn history_entry(r: session::Retained) -> history::Entry {
    let mut entry = history::Entry::new(
        history::Kind::Dictation,
        r.started_ms,
        r.ended_ms.unwrap_or(r.started_ms),
        r.audio_ms.unwrap_or(0),
        r.text,
    );
    entry.ended_ms = r.ended_ms;
    entry.audio_ms = r.audio_ms;
    entry.app_bundle = r.app_bundle;
    entry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivers_all_sentences_once_as_a_paragraph_only_in_tap_mode() {
        let original = "First sentence.\r\nSecond sentence.\n\nLast sentence.";
        for (mode, expected) in [
            ("toggle", "First sentence. Second sentence. Last sentence."),
            ("hold", original),
        ] {
            let mut sessions = session::Sessions::default();
            let id = sessions.begin();
            sessions.get(id).unwrap().cfg.hotkey_mode = mode.into();
            let mut writes = Vec::new();
            for _ in 0..2 {
                deliver_transcript(&mut sessions, id, original.into(), |_, text| {
                    writes.push(text.to_owned());
                    Ok(())
                })
                .unwrap();
            }
            assert_eq!(writes, [expected]);
            assert_eq!(sessions.take_history(id).unwrap().text, original);
        }
    }
}
