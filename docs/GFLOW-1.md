# GFLOW-1 · UI handoff for Claude

The backend is ready for the menu and indicator. **Keep this change out of a
release until the controls, indicator, and setup guidance are connected.**
The first launch switches legacy desktop settings to tap. A released key
can leave the microphone recording.

## Menu and setup

- Add checked items **Hold to talk** and **Tap to start/stop** to the tray
  using IDs `hotkey-mode-hold` and `hotkey-mode-toggle`. Update both checks
  in place from `hotkey_mode` in `refresh_menu_on_main`. The event handler
  already saves the mode and refreshes on success or failure.
- In the standalone menu, read `menu_state().hotkey_mode` and invoke
  `menu_set_hotkey_mode` with `{ mode: "hold" }` or `{ mode: "toggle" }`.
  The selection applies to the next recording.
- Update setup's microphone, practice, and finish instructions for both
  modes. Tap keeps listening after release.

## Floating indicator

- Preload one hidden, unfocused, borderless Tauri window labeled `indicator`
  with first-click acceptance enabled. Supply the frame and page before
  `indicator::initialize`. The native panel uses that frame and hosts the
  view on the main thread. Leave showing and hiding to the panel.
- Listen for `dictation-phase` on the indicator webview window, then invoke
  `indicator_state` to synchronize. The payload is `{phase: "recording", id}`,
  `{phase: "transcribing", id}`, or `{phase: "idle"}`. Hold and meetings
  never show the panel.
- While recording, sample `indicator_level` with `{id}` roughly 30 times per
  second. Each call returns the peak since the previous read, normalized to
  0–1. Show a recording glyph and use recent levels for wave height. Silence
  should be flat. Invoke `indicator_stop` with the displayed `{id}` on click.
- On transcribing, stop polling, disable clicks, and show the processing
  state. Clear the waveform on idle. Discard late responses from old sessions.

## Bundled app checks

Use a disposable document and nonpersonal speech. Verify both mode choices
after restarting. Capture a short video with the shortcut press visible.
Check that the indicator appears within 200 ms and focus stays at the original
caret. Dictate several sentences with a silent pause, stop by shortcut, then
repeat with a click. Confirm the wave settles during silence, the panel shows
transcription then disappears, and each recording inserts one paragraph once.
Check hold with press, sustained key-down, and release. Restore tap and attach
the video to the PR.
