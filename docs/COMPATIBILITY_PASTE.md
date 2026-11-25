# Teams compatibility paste (experimental, opt-in, off by default)

Some apps never report a focused element through Accessibility. Microsoft Teams
(`com.microsoft.teams2`) returns "no value" for `AXFocusedUIElement` on every
root, so the guarded Accessibility and keystroke routes cannot capture a
destination there, and dictation falls back to recovery text. This experiment
adds a third route for that one case: put the transcript on the clipboard and
send a single Command-V to the captured app.

From 0.5.0 the release app includes this route, **off by default**. A user turns
it on in SETTINGS > TEAMS COMPATIBILITY PASTE, which shows the privacy notice
below. Nothing changes for anyone who leaves it off. While it is on, the
transcript is briefly on the clipboard, where clipboard managers and other apps
can read it, and Greta cannot see which Teams field receives the paste; the
result is reported as "sent, unconfirmed". It cannot make every text field
work: it applies only to apps on a fixed list (currently only the new Teams).
The separate experiment build below remains for isolated testing.

## Isolated experiment build

Build the experiment as its own app so it never shares identity, permissions,
configuration, history, or caches with the release (`com.matthewkope.gretchenflow`)
or the shared test build (`com.matthewkope.gretchenflow.test`):

```sh
desktop/scripts/compatpaste-build.sh
```

The script pins `CARGO_TARGET_DIR` to `desktop/src-tauri/target`, runs `cargo
tauri build --features compatpaste-build --config tauri.compatpaste.conf.json`
(the experiment config's only bundle target is `app`), and signs that bundle with the existing identity whose full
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
app. The experiment build is accelerator-only: it never starts the global
Fn/flagsChanged event tap that release and test builds use for bare-modifier
hotkeys, so the app itself never triggers an Input Monitoring request, and an
Fn/Globe or bare-modifier hotkey does nothing in it. With an ordinary
accelerator it needs only Accessibility and Microphone. Grant them by hand
when a live run is approved.

A separate bundle ID does not separate global hotkeys. If a release or test
build is running and already owns the chosen accelerator, the experiment only
logs `ignoring unavailable ... shortcut` and keeps running, and pressing the
chord dictates into that other build and its history. A release or test build
also reacts to any bare modifier it watches (Fn/Globe, Ctrl, Cmd, Alt or
Shift set as its hotkey) even when that modifier is part of the experiment's
chord, or part of any other chord: with a bare Cmd hotkey in toggle mode, for
example, pressing Cmd+C or Cmd+Tab to prepare the trial starts that build's
recorder, and releasing Cmd does not stop it. An ordinary accelerator such as
Cmd+C, owned by any running build (including the experiment), likewise starts
that build's recorder instead of copying. See the live procedure for how
to choose and confirm the accelerator and how to prepare without such keys.

Reading the clipboard snapshot may additionally
cause macOS (15.4 and later) to show a paste-access prompt for this new app
identity; that prompt is not approved (see the live procedure).

The model cache starts empty, so the first launch does not download anything
by itself: it opens the setup window, and the tester starts the experiment
build's own download of the existing default model there. The setup window
is shared with the release app and still shows an "Allow Input Monitoring"
step and a practice dictation. Close setup as soon as the model is ready:
**skip the Input Monitoring step** (do not enable it in System Settings) and
**skip the practice dictation**. Neither is part of the authorized trial.

## Turning it on and off

`compatibility_paste` is off by default in every build. Turn it on with the
SETTINGS > TEAMS COMPATIBILITY PASTE checkbox (or `"compatibility_paste": true`
in that build's own `config.json`); unticking it removes the key. Only a
literal `true` opts in; any other value leaves the route off. While it is off,
no build reads the key-down foreground app for this route or pastes through
the clipboard. Every build keeps the key as an opaque, preserved setting, so no
value of it makes a build discard the rest of the config (for example a
disabled history). The value is read once per recording, at key-down, so a
change applies to the next dictation. The experiment build
(`compatpaste-build`) differs only in its separate identity, storage and
accelerator-only hotkeys; the release keeps its own config, history, models,
Fn/Globe hotkey and onboarding.

The route is used only for apps in `COMPATIBILITY_PASTE_APPS` in
`desktop/src-tauri/src/inject.rs`: currently only `com.microsoft.teams2` (the
new Teams client, where the failure was reproduced). The legacy
`com.microsoft.teams` client is not included. Adding an app needs its own
decision and testing.

## Privacy notice

- The transcript is on the general clipboard while the paste is pending. The
  provider supplies it only to a *first request* made within 1.5 s of the
  write. Once supplied, macOS keeps that copy on the clipboard, and any later
  reader gets it without asking Greta, until cleanup replaces it: normally
  2 seconds after the write (the 1.5 s request deadline, counted from the
  write, plus a 0.5 s grace), but later if Greta's main run loop is busy
  and its timers run late (or until another copy, if Greta's restore is
  skipped because someone copied first). Any app or clipboard utility that reads the clipboard
  meanwhile can see it, and some may keep it in their history.
- Greta marks its clipboard entry with the `org.nspasteboard.TransientType`
  and `org.nspasteboard.ConcealedType` conventions. Clipboard managers that
  follow these conventions skip the entry; managers that ignore them may keep
  the transcript.
- The entry is local to this Mac, so it is not sent to Universal Clipboard or
  Handoff.
- To restore what you had copied, Greta reads your current clipboard into
  memory and keeps it there until cleanup. The snapshot's contents are never
  logged or written to disk. Cleanup does write one diagnostic log line,
  `compatibility_paste_cleanup`, with three fields and no clipboard or
  transcript text: `data_requested` (whether a timely first request reached
  the provider), `restore` (`Restored`, `LeftUserCopy`, `Unrequested` or
  `WriteFailed`) and `previous_clipboard_restored`.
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
   count is still current, so a copy made just after the clear normally does
   not get the transcript appended to it (the check-to-write race below still
   applies). The provider answers a first request only until the request
   deadline, 1.5 s after the write.
7. **Check before the chord.** Greta repeats the destination, held-key and
   app-instance checks, resolves the Command-V key again and refuses if the
   layout now maps it differently, refuses if the request deadline has
   already passed (so no chord is sent for an offer that would supply
   nothing), and finally confirms its lease still owns the clipboard. On any failure it withdraws the transcript and restores the
   snapshot (only while it still owns the clipboard) and does not paste.
8. **Paste.** Greta posts exactly one Command-V key-down/key-up pair to the
   captured pid. It never sends Return, and it never retries automatically.
9. **Cleanup.** A bounded state machine runs from one-shot main run-loop
   timers; it never blocks, spins the run loop, or holds the session lock.
   - The provider decides timeliness itself: a *first* request after the
     deadline receives nothing and does not count as requested, even if the
     cleanup timer has not run yet because the main run loop was busy. When
     the timer runs, it only acts on that decision. Text already supplied to
     a timely request stays readable by anyone until cleanup replaces it, and
     cleanup can run late when the run loop is busy.
   - **Not requested:** the transcript is withdrawn, so a late first
     request receives nothing. The previous clipboard is **not** restored and the snapshot is
     dropped; the log records `previous_clipboard_restored: false`. The
     clipboard holds Greta's empty entry until you copy something, and later
     pastes are refused until then.
   - The request step fires at the request deadline, 1.5 s after the write
     (not 1.5 s after the chord), so slow checks before the chord do not
     extend the offer.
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
Dock while Greta is running, or use the tray menu), go to its HISTORY tab, and
click COPY on the dictation: that copies it to the clipboard. Do **not** use the Recent items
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
- **Cleanup.** The provider supplies the text to one first request.
  Unrequested: withdrawn, never restored, and a late first request gets
  nothing. Requested: restored only after the
  grace step and only while owned. Intervening copies are never overwritten.
  A first request after the deadline (even before cleanup runs) supplies
  nothing and never leads to a restore. An offer that expires before the
  chord is not posted; the clipboard is restored instead. A new paste is refused while one settles. Quit
  settles with the same rules. Write, preparation and event failures are
  handled. The fake clipboard uses the production `Offer` (the provider's
  supply/withdraw/deadline logic), which `clipboard.rs` also tests directly.
- **Build gate.** The key-down decision is driven with a controlled
  foreground reader: with `--features compatpaste-build` an opted-in
  recording reads the supplied Teams instance once and captures the paste
  route; disabled recordings, ordinary builds and `test-build` builds read
  nothing and refuse the route. Enabling both features is a compile error.
  `config.rs` tests check that any `compatibility_paste` value keeps the rest
  of the config (such as disabled history) and that only `true` opts in.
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

Scope of consent: the user has authorized only one restricted, supervised
attempt with disposable, known test clipboard contents, coordinated through
MAIN. This is scoped experiment consent, not a waiver of the races above and
not approval to merge or release. Use with real or arbitrary clipboard
contents stays gated on a separate decision.

The authorized attempt, and nothing more:

1. Do nothing until MAIN coordinates the start. Before the attempt, the
   user confirms with MAIN that every other recorder app, including the
   release and test Greta Flow builds, has been quit by the user. This
   procedure never quits apps itself; if that cannot be confirmed, stop.
2. Use the experiment build only, with `compatibility_paste` set to `true`
   in its own config and an ordinary accelerator hotkey (not Fn/Globe, so no
   Input Monitoring grant is needed). The accelerator must conflict with
   neither the hotkeys of any other Greta Flow build that is running (release
   or test) nor any bare modifier such a build watches (Fn/Globe, Ctrl, Cmd,
   Alt or Shift set as its hotkey); if no other build is running, there is
   nothing to conflict with. Confirm registration without pressing the chord:
   the experiment's startup banner (`Gretchen Flow starting (model: ...,
   shortcuts: ..., mode: ...)`) must list exactly the intended accelerator,
   and that startup must log neither `ignoring invalid Dictate shortcut` nor
   `ignoring unavailable Dictate shortcut`. Do not do a practice dictation to
   check it. If ownership of the chord is uncertain in any way, stop before
   the attempt and report to MAIN.
3. At the coordinated start, the user copies known, disposable text (for
   example `DISPOSABLE-CLIPBOARD-1`) as the clipboard contents. Do not type
   anything during preparation: the marker must already exist, prepared
   beforehand, in a plain-text document (for example a TextEdit document in
   Format > Make Plain Text) whose only contents are the marker. Select it
   with the mouse and copy it with the mouse (Edit > Copy or the context
   menu), never with Cmd+C or any other keyboard chord: a running build,
   including the experiment, may own that chord or watch one of its
   modifiers and would start recording instead of copying. Never copy it from
   a web page, chat or rich-text document, which can add HTML, a source URL
   or other metadata. If no such prepared plain-text marker is available, or
   it cannot be copied this way, stop before the trial and report to MAIN; do
   not create one by typing during the session.
4. Focus an empty, unsent, current compose field in the new Teams client
   (`com.microsoft.teams2`) in a disposable chat, by clicking, not with
   Cmd+Tab or any other keyboard chord. Do not press Return.
5. Do not copy anything, in any app, during the attempt.
6. Dictate once, saying a known, disposable phrase agreed with MAIN in
   advance (for example "disposable test phrase one"). There is no retry, automatic or manual, within this
   authorization. No practice dictation, in setup or elsewhere, and no other
   target.
   If macOS shows any paste-access or pasteboard privacy prompt for Greta,
   **stop**: choose neither a persistent nor a one-time grant (no "Allow",
   "Always Allow" or "Allow Paste"), do not retry, and report the exact
   prompt text to MAIN for a user decision. No such grant is authorized.
7. Record evidence: the outcome line and, if cleanup ran, the `restore`
   value of the `compatibility_paste_cleanup` line. Nothing else is read.
   - Never open, paste, copy or otherwise read the clipboard, take
     screenshots, or query field contents through Accessibility. A cleanup
     result describes Greta's earlier write, not what the clipboard holds
     now: record clipboard restoration as **UNVERIFIED**.
   - If the outcome is `compatibility_paste_sent_unconfirmed`, wait for the
     final cleanup line (normally about 1.5–2 s after the paste, later if the
     app is busy) before doing anything else. If the paste was refused, a
     cleanup line exists only if the clipboard had been written; do not wait
     for one otherwise, and do not retry to obtain one.
   - Stop conditions first: if anything interrupted the attempt, anything
     may have been copied during it, the cleanup status is anything other
     than `Restored`, or the compose field may hold anything unexpected,
     record the field as "unverified" and stop without looking at it.
   - Only when none of those apply may the user, voluntarily, report whether
     the visible text in the (previously empty, unsent) Teams compose field
     matches the agreed disposable phrase: "match" or "no match", nothing
     more. Never transcribe or capture it.

   Leave the message unsent.

Any other live case (other Teams fields, password fields, other apps,
repeated dictations, real clipboard contents) is **NOT AUTHORIZED** and is
not part of this procedure; such cases are covered only by the offline
fake-backend tests above.

Run the three commands in `CLAUDE.md` for the offline checks.
