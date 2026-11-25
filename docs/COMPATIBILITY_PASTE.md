# Experimental compatibility paste (opt-in, off by default)

Some apps never report a focused element through Accessibility. Microsoft Teams
(`com.microsoft.teams2`) returns "no value" for `AXFocusedUIElement` on every
root, so the guarded Accessibility and keystroke routes cannot capture a
destination there, and dictation falls back to recovery text. This experiment
adds a third route for that one case: put the transcript on the clipboard and
send a single Command-V to the captured app.

This experiment is separate from the secure release and is not part of it.
It is **not approved for everyday use or for real or sensitive clipboard
contents**; see [Live trials](#live-trials-supervised-not-yet-run).
It cannot make every text field work. It applies only to apps on a fixed list,
and it cannot prove which field in that app receives the text.

## Isolated experiment build

Build the experiment as its own app so it never shares identity, permissions,
configuration, history, or caches with the release (`com.matthewkope.gretchenflow`)
or the shared test build (`com.matthewkope.gretchenflow.test`):

```sh
desktop/scripts/compatpaste-build.sh
```

The script pins `CARGO_TARGET_DIR` to `desktop/src-tauri/target`, runs `cargo
tauri build --features compatpaste-build --config tauri.compatpaste.conf.json
--bundles app`, and signs that bundle with the existing identity whose full
common name is exactly `Gretchen Flow Signing`, by its hash. It stops before
building if there is not exactly one such identity, and never creates or
exports a certificate or key. It prints the designated requirement and the
SHA-256 of the main executable of the bundle it signed. It does not install the
app, copy it to `/Applications`, quit or launch apps, or change TCC.

| | Experiment build |
|---|---|
| Bundle ID | `com.matthewkope.gretchenflow.compatpaste` |
| Name | Greta Flow Compatibility Test |
| Config | `~/.config/gretchen-flow-compatpaste/config.json` |
| History | `~/Library/Application Support/gretchen-flow-compatpaste/` |
| Model cache | `~/.cache/gretchen-flow-compatpaste/models/` |

The `compatpaste-build` feature cannot be combined with `test-build`; the
compiler rejects it. Release and test-build paths are unchanged.

Because the bundle ID differs, macOS keeps separate permission grants for this
app. With an ordinary accelerator (not Fn/Globe) it needs only Accessibility
and Microphone; Input Monitoring is not needed. Grant them by hand when a live
run is approved. The model cache starts empty, so the first launch does not
download anything by itself: it opens the setup window, and the tester starts
the experiment build's own model download there.

## Turning it on and off

`compatibility_paste` is off by default, and only the experiment build
(`compatpaste-build`) honors it. Release builds and `test-build` builds ignore
the key even when it is `true`: they never read the key-down foreground app
for this route and never paste through the clipboard. In the experiment
build, set `"compatibility_paste": true` in
`~/.config/gretchen-flow-compatpaste/config.json` and restart the app. To
opt out, set it to `false` or remove the key. The value is read once per
recording, at key-down. There is no menu or settings control yet.

The route is used only for apps in `COMPATIBILITY_PASTE_APPS` in
`desktop/src-tauri/src/inject.rs`: currently only `com.microsoft.teams2` (the
new Teams client, where the failure was reproduced). The legacy
`com.microsoft.teams` client is not included. Adding an app needs its own
decision and testing.

## Privacy notice

- For up to about 2 seconds the transcript is offered on the general
  clipboard. Any app or clipboard utility that reads the clipboard during that
  time can see it, and some may keep it in their history.
- Greta marks its clipboard entry with the `org.nspasteboard.TransientType`
  and `org.nspasteboard.ConcealedType` conventions. Clipboard managers that
  follow these conventions skip the entry; managers that ignore them may keep
  the transcript.
- The entry is local to this Mac, so it is not sent to Universal Clipboard or
  Handoff.
- To restore what you had copied, Greta reads your current clipboard into
  memory and keeps it there until cleanup. That snapshot, and the clipboard
  cleanup diagnostics, are never logged or written to disk. The cleanup log
  line records only whether the data was requested and how cleanup ended.
- Normal transcript history still applies. With history enabled (the
  default), the transcript of a pasted or refused dictation is written to the
  build's `history.jsonl`, exactly as on the other routes.

## When the route is chosen

At key-down, Greta records the foreground app (pid, bundle ID and launch
time) from process state only, with no Accessibility or keyboard-layout calls.
At capture, all of the following must be true:

1. `compatibility_paste` is enabled.
2. Accessibility reports no value (`-25212`) for `AXFocusedUIElement`.
   Every other AX status (unsupported attribute, permission, timeout,
   invalid element) still fails closed. If an element *is* focused, the
   existing routes run unchanged, and that includes refusing secure text
   fields.
3. The frontmost process is an external app (not Greta), its bundle ID is on
   the list, and it has a launch time. An app without a launch time has no
   instance evidence and is refused.
4. That app instance is the same one recorded at key-down. Switching apps
   between key-down and capture refuses the route.
5. Secure Event Input is off.

## Delivery

Delivery happens once, on the main thread, while holding the session lock.
Cancellation, a newer recording, expiry, and the one-attempt rule are therefore
still checked first. Greta never activates or focuses an app. Any failure
below leaves the transcript in recovery:

1. **Destination.** The same app instance must still be frontmost: same pid,
   same bundle ID, same launch time (a missing launch time refuses). Secure
   input must be off. If a focused element has appeared, it must belong to
   that app and must not be a password field. The route stays on paste and
   does not switch to a newly appeared native target. The foreground app and
   secure input are checked again after the Accessibility query.
2. **Keyboard.** The current layout must have a key that types "v" with Command
   held, and no modifier or other key may be held.
3. **Settling paste.** If an earlier paste's cleanup is still pending, the new
   paste is refused rather than mixing the two.
4. **Clipboard snapshot.** Greta reads the clipboard's change count, then
   checks the types of every item before reading any data. It prepares the
   complete set of restore items now, before the transcript is published; if
   any representation cannot be prepared the paste is refused and nothing is
   touched. It accepts at
   most four items of these formats only: plain text (UTF-8, UTF-16), RTF,
   HTML, `public.url` and `org.chromium.source-url`. Anything else (files,
   images, other app formats, or concealed or transient entries such as a
   copied password) refuses the paste without reading that data or changing
   the clipboard. A failed read is a refusal, not an empty clipboard. Each
   representation's length is checked against the 1 MiB budget before Greta
   copies it; AppKit may still have materialized the native data. If the
   change count moved while reading, the paste is refused.
5. **Check before publishing.** The destination, app instance, secure input,
   held keys and the Command-V key are checked again before the transcript
   touches the clipboard.
6. **Clipboard write.** Greta prepares one local-only item that supplies the
   transcript lazily, with the transient/concealed types. If it cannot be
   prepared, or the change count is no longer the snapshot's, nothing is
   cleared. Otherwise Greta clears the clipboard, keeps the change count that
   the clear returned as its lease, and writes its item only if that change
   count is still current (so a copy made just after the clear never has the
   transcript appended to it). The transcript is offered only until the
   request deadline, 1.5 s after the write.
7. **Check before the chord.** Greta repeats the destination, held-key and
   app-instance checks, resolves the Command-V key again and refuses if the
   layout now maps it differently, and finally confirms its lease still owns
   the clipboard. On any failure it withdraws the transcript and restores the
   snapshot (only while it still owns the clipboard) and does not paste.
8. **Paste.** Greta posts exactly one Command-V key-down/key-up pair to the
   captured pid. It never sends Return, and it never retries automatically.
9. **Cleanup.** A bounded state machine runs from one-shot main run-loop
   timers; it never blocks, spins the run loop, or holds the session lock.
   - The provider decides timeliness itself: a request after the deadline
     receives nothing and does not count as requested, even if the cleanup
     timer has not run yet because the main run loop was busy. When the timer
     runs, it only acts on that decision.
   - **Not requested:** the transcript is withdrawn, so a late paste receives
     nothing. The previous clipboard is **not** restored and the snapshot is
     dropped; the log records `previous_clipboard_restored: false`. The
     clipboard holds Greta's empty entry until you copy something, and later
     pastes are refused until then.
   - **Requested:** after a further 0.5 s grace, the transcript is withdrawn
     and the snapshot is restored, but only while Greta's lease still owns the
     clipboard. If anyone copied something in the meantime, that copy is left
     alone. The prepared items are written only if the change count returned
     by the restoring clear is still current; a write failure after clearing
     is logged as such.
   - **Quit.** Quitting Greta settles a pending cleanup immediately with the
     same rules: restore while owned if requested (cutting the grace short),
     otherwise withdraw without restoring.

Line breaks, tabs, and other control characters become single spaces, as on
the typing route. A pasted line break might send a chat message, so it is
never pasted. History and recovery keep the original transcript.

**Outcome.** A successful paste is logged as
`compatibility_paste_sent_unconfirmed`, not as `inserted`. A paste that is
refused before the chord is sent stays recoverable.

**The data-request signal.** The lazy provider tells Greta whether some process
asked for the data. That process could be a clipboard utility rather than the
app, so the signal only chooses between restoring and not restoring. It is
logged as a diagnostic and is never treated as proof of insertion.

## Known limits and races

- **Wrong field.** Without an Accessibility caret, Greta binds an app, not a
  field. Text can land in the Teams search box or any other control that
  accepts paste. A control that ignores paste receives nothing, and Greta
  cannot tell that this happened.
- **Password fields.** Without Accessibility, a password field is detected only
  if it turns on Secure Event Input. A password field that does not turn it on
  cannot be detected.
- **Check-to-paste window.** macOS cannot freeze focus or secure input between
  the last check and the moment the app handles the event. A switch inside
  that window can redirect the paste or drop it. The events are posted to the
  captured pid, so they are not delivered to another app.
- **Clipboard ownership race.** AppKit has no conditional "replace only if
  unchanged" operation. Greta compares the change count immediately before
  every clear, restore and chord, but another app can still copy between that
  comparison and the clear, or between the post-clear check and the write. In
  those windows Greta can overwrite the newer copy or add its items to it (on
  write or restore), or the chord can paste whatever that app copied. A check
  made after the transcript is published cannot undo its disclosure. The
  windows are short but cannot be closed.
- **Prior or later clipboard pasted late.** macOS lets any process read the
  clipboard at any time and does not say which process asked. The Command-V
  chord is queued to Teams, and Teams may handle it late. If a clipboard
  utility requests the transcript first, Greta treats it as requested and
  restores after the grace period (or at once on quit); a delayed Cmd+V then
  pastes the restored previous clipboard. A delayed Cmd+V can likewise paste
  anything copied after the write, by you or another app. Change-count checks
  and the provider deadline cannot eliminate every such race. This is why the
  route is not approved for everyday use or real clipboard contents.
- **Unrequested paste loses the previous clipboard.** When nothing requests
  the transcript, the previous clipboard is deliberately not restored.
- **Slow clipboard owners.** Reading the clipboard can wait on the app that
  owns it. Restoring changes the clipboard's change count, which some
  clipboard tools notice. Restoring an empty clipboard clears it, and Greta
  does this only while its own lease still owns the clipboard.
- **Restrictive clipboard check.** The format check is strict. Copies from apps
  that attach other formats cause a refusal until something plain is copied.
- **Uncertain delivery.** Posting with `post_to_pid` has not been validated
  against Teams' WebView. If Teams ignores pid-targeted chords, the paste
  silently does nothing, and Greta does not retry. Recover the transcript
  manually.
- **Recent menu.** Recent-item insertion from the tray types the text with the
  existing routes and does not use this route; in no-focus Teams it fails and
  leaves the clipboard unchanged.

## Non-restoring alternative

If restoring the previous clipboard is not acceptable, leave
`compatibility_paste` off. Dictation into Teams then falls back to recovery
as before. Open the app's own window (click the app icon in Finder or the
Dock while Greta is running), and click the dictation in that window's
Recent list: that copies it to the clipboard. Do **not** use the Recent items
in the tray menu: they try to type the text, fail in Teams, and leave your old
clipboard in place, so a Cmd+V would paste that old content. Check that the
clipboard holds the transcript before pasting it into Teams yourself. Copying
replaces the clipboard like any other copy, and nothing is restored
afterwards. This needs history enabled.

## Offline validation

`inject.rs` tests drive the route through the `Fake` backend:

- **Route choice.** The route is chosen only when the opt-in is on, the app is
  `com.microsoft.teams2` (the legacy `com.microsoft.teams` and other apps are
  refused), the app instance matches key-down, and AX reports no value. It is
  not chosen on AX errors, for apps without instance evidence, for Greta
  itself, or under secure input. Focused routes are unchanged with the opt-in on.
- **Refusals before the clipboard changes.** The paste is refused, with the
  clipboard untouched, when the app switched, the pid was reused by a relaunch,
  instance evidence vanished, secure input is on, a secure or foreign focus
  appeared, an AX error occurred, a key is held, the layout has no V key, or
  the clipboard cannot be restored; and when any of these, a layout change, or
  a copy happens during the snapshot (the newer copy is never cleared).
- **Changes after the clipboard write.** The paste is aborted and the clipboard
  restored when the app, a key, secure input, AX, the app identity, or the
  Command-V key changes after the write. An intervening copy also aborts, and
  that copy is kept.
- **Cleanup.** The text is offered once. Unrequested: withdrawn, never
  restored, and late reads get nothing. Requested: restored only after the
  grace step and only while owned. Intervening copies are never overwritten.
  A request after the deadline (even before cleanup runs) supplies nothing and
  never leads to a restore. A new paste is refused while one settles. Quit
  settles with the same rules. Write, preparation and event failures are
  handled. The fake clipboard uses the production `Offer` (the provider's
  supply/withdraw/deadline logic), which `clipboard.rs` also tests directly.
- **Build gate.** `Compatibility::at_key_down(true)` enables the route only
  with `--features compatpaste-build`; ordinary and `test-build` builds refuse
  it. Enabling both features is a compile error.
- **Session rules.** One chord, no route switch, no retry, controls flattened.
  Cancelled and superseded sessions never paste.
- **Build identity.** `config.rs` tests check the storage and model-cache
  names for the active build and parse `tauri.compatpaste.conf.json` to check
  its bundle ID and name differ from the release and test builds. Run them
  with and without `--features compatpaste-build`.

These tests never touch the real clipboard, keyboard, or any app. The macOS
layer in `clipboard.rs` (pasteboard, lazy provider, timers, key state, layout
lookup) is compiled and linted but has not been run.

## Live trials (supervised, not yet run)

Scope of consent: the user has authorized only a restricted, supervised
experiment with disposable, known test clipboard contents, coordinated through
MAIN. This is scoped experiment consent, not a waiver of the races above and
not approval to merge or release. Use with real or arbitrary clipboard
contents stays gated on a separate decision.

No live run happens without consent coordinated through MAIN. Each trial is a
single attempt with no automatic retry. Before **each** trial:

1. Use the experiment build only, with `compatibility_paste` enabled in its
   own config.
2. Clear the clipboard, or copy a disposable, known marker such as
   `DISPOSABLE-CLIPBOARD-<n>`, so nothing private can be pasted late or lost.
3. Use only an empty, unsent, current Teams compose field in a disposable
   chat, never a real conversation; do not press Return.
4. Do not copy anything else, in any app, during the attempt.
5. Afterwards, record the outcome, the cleanup log line, and what the
   clipboard and the Teams field contain. Copy a fresh disposable marker
   before the next trial (an unrequested paste leaves Greta's empty entry,
   which refuses the next paste).

| # | Case | Expected |
|---|---|---|
| P1–P3 | Teams chat compose, channel reply, meeting chat | Pasted once, not sent; marker restored |
| P4 | Teams search box | Text lands in search (documented wrong-field limit) |
| P5 | Multi-sentence with a spoken new line | One line, message not sent |
| P6 | Switch apps between key-down and release | No paste; recovery kept; clipboard unchanged |
| P7 | Hold Shift/Command at delivery | Refused; clipboard unchanged |
| P8 | Clipboard holds a Finder file or image | Refused; clipboard unchanged |
| P9 | Clipboard holds disposable rich text from TextEdit/Safari | Pasted and restored, or refused if extra formats; record which |
| P10 | Secure Event Input on | Refused |
| P11 | Teams sign-in password field, if reachable | Refused; otherwise record as a known gap |
| P12 | Teams relaunched during transcription | Refused (launch time differs) |
| P13 | Teams non-text area focused | Nothing pasted; record the data-request flag and whether the marker was restored |
| P14 | Clipboard manager running | Record whether the transcript appears in its history |
| P15 | `post_to_pid` accepted by Teams | Record; if not, the route does not work in Teams |
| P16 | Non-QWERTY layout (e.g. Dvorak – QWERTY ⌘) | Command-V resolved correctly, or refused |
| P17 | Second dictation within 2 s of the first | Second refused; recovery kept |
| R1–R7 | TextEdit, browsers, Notes, Slack, VS Code, Terminal; unlisted app without focus | Same route and result as with the option off |

Run the three commands in `CLAUDE.md` for the offline checks.
