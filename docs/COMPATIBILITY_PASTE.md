# Experimental compatibility paste (opt-in, off by default)

Some apps never report a focused element through Accessibility. Microsoft Teams
(`com.microsoft.teams2`) returns "no value" for `AXFocusedUIElement` on every
root, so the guarded Accessibility and keystroke routes cannot capture a
destination there, and dictation falls back to recovery text. This experiment
adds a third route for that one case: put the transcript on the clipboard and
send a single Command-V to the captured app.

This experiment is separate from the secure release and is not part of it.
It cannot make every text field work. It applies only to apps on a fixed list,
and it cannot prove which field in that app receives the text.

## Turning it on and off

Set `"compatibility_paste": true` in `~/.config/gretchen-flow/config.json`
(the test build uses `~/.config/gretchen-flow-test/config.json`) and restart
the app. To opt out, set it to `false` or remove the key. The value is read
once per recording, at key-down. There is no menu or settings control yet.

The route is used only for apps in `COMPATIBILITY_PASTE_APPS` in
`desktop/src-tauri/src/inject.rs`: currently `com.microsoft.teams2` and
`com.microsoft.teams`. Adding an app needs its own decision and testing.

## Privacy notice

- For about 1.5 seconds the transcript is on the general clipboard. Any app
  or clipboard utility that reads the clipboard during that time can see it,
  and some may keep it in their history.
- Greta marks its clipboard entry with the `org.nspasteboard.TransientType`
  and `org.nspasteboard.ConcealedType` conventions. Clipboard managers that
  follow these conventions skip the entry; managers that ignore them may keep
  the transcript.
- The entry is local to this Mac, so it is not sent to Universal Clipboard or
  Handoff.
- To restore what you had copied, Greta reads your current clipboard into
  memory and keeps it there for about 1.5 seconds. Nothing from it, and no
  transcript, is logged or written to disk. The only log line records whether
  the data was requested and how the clipboard was restored.

## When the route is chosen

At key-down, all of the following must be true:

1. `compatibility_paste` is enabled.
2. Accessibility reports no focused element (`-25212` no value, or `-25205`
   unsupported). Permission, timeout, invalid-element and other AX errors
   still fail closed. If an element *is* focused, the existing routes run
   unchanged, and that includes refusing secure text fields.
3. The frontmost process is an external app (not Greta), and its bundle ID is
   on the list. Greta records its bundle ID and launch time.
4. Secure Event Input is off.

## Delivery

Delivery happens once, on the main thread, while holding the session lock.
Cancellation, a newer recording, expiry, and the one-attempt rule are therefore
still checked first. Greta never activates or focuses an app. Before it sends
the paste it checks the following, and any failure leaves the transcript in
recovery:

1. **Destination.** The same app instance must still be frontmost: same pid,
   same bundle ID, same launch time. Secure input must be off. If a focused
   element has appeared, it must belong to that app and must not be a password
   field. The route stays on paste and does not switch to a newly appeared
   native target. The foreground app and secure input are checked again after
   the Accessibility query.
2. **Keyboard.** The current layout must have a key that types "v" with Command
   held, and no modifier or other key may be held. Otherwise the paste is
   refused. This stops a held Shift or Option from turning the chord into a
   different shortcut.
3. **Clipboard snapshot.** Any paste whose restore is still pending is finished
   first. Greta then reads the clipboard, accepting at most four items and
   1 MiB of these formats only: plain text (UTF-8, UTF-16), RTF, HTML,
   `public.url` and `org.chromium.source-url`. If the clipboard holds anything
   else (files, images, other app formats, or concealed or transient entries
   such as a copied password), Greta refuses to paste and does not change the
   clipboard.
4. **Clipboard write.** Greta writes one local-only item that supplies the
   transcript lazily, together with the marker types.
5. **Second check.** Greta repeats the destination and key checks, and confirms
   its write still owns the clipboard. If anything has changed, it restores the
   clipboard and does not paste.
6. **Paste.** Greta posts exactly one Command-V key-down/key-up pair to the
   captured pid. It never sends Return, and it never retries automatically.
7. **Cleanup.** About 1.5 seconds later, a one-shot main run-loop timer stops
   the lazy provider. If Greta's write still owns the clipboard, the timer
   restores the snapshot. If anyone copied something in the meantime, that copy
   is left alone. The timer never blocks or spins the run loop.

Line breaks, tabs, and other control characters become single spaces, as on
the typing route. A pasted line break might send a chat message, so it is
never pasted. History and recovery keep the original transcript.

**Outcome.** A successful paste is logged as
`compatibility_paste_sent_unconfirmed`, not as `inserted`. A paste that is
refused before the chord is sent stays recoverable.

**The data-request signal.** The lazy provider tells Greta whether some process
asked for the data. That process could be a clipboard utility rather than the
app, so the signal is logged only as a diagnostic and is never treated as
proof of insertion.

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
- **Late paste.** If the app reads the clipboard after the restore delay, it
  receives the restored clipboard instead of the transcript.
- **Slow clipboard owners.** Reading the clipboard can wait on the app that
  owns it. Restoring changes the clipboard's change count, which some
  clipboard tools notice. Restoring an empty clipboard clears it, and Greta
  does this only while its own write still owns the clipboard.
- **Restrictive clipboard check.** The format check is strict. Copies from apps
  that attach other formats cause a refusal until something plain is copied.
- **Uncertain delivery.** Posting with `post_to_pid` has not been validated
  against Teams' WebView. If Teams ignores pid-targeted chords, the paste
  silently does nothing, and Greta does not retry. Recover the transcript
  manually.
- **Recent menu.** Recent-item insertion from the tray does not use this route.

## Offline validation

`inject.rs` tests drive the route through the `Fake` backend:

- **Route choice.** The route is chosen only when the opt-in is on, the app is
  on the list, and AX reports no value. It is not chosen on AX errors, for
  unlisted apps, for Greta itself, or under secure input. Focused routes are
  unchanged with the opt-in on.
- **Refusals before the clipboard changes.** The paste is refused, with the
  clipboard untouched, when the app switched, the pid was reused by a relaunch,
  secure input is on, a secure or foreign focus appeared, an AX error occurred,
  a key is held, the layout has no V key, or the clipboard cannot be restored.
- **Changes after the clipboard write.** The paste is aborted and the clipboard
  restored when the app, a key, secure input, AX, or the app identity changes
  after the write. An intervening copy also aborts, and that copy is kept.
- **Cleanup.** The text is offered once. A late read gets nothing. The snapshot
  is restored only while Greta owns the clipboard. A pending restore finishes
  before the next snapshot. Write, event, and restore failures are handled.
- **Session rules.** One chord, no route switch, no retry, controls flattened.
  Cancelled and superseded sessions never paste.

These tests never touch the real clipboard, keyboard, or any app. The macOS
layer in `clipboard.rs` (pasteboard, lazy provider, timer, key state, layout
lookup) is compiled and linted but has not been run.

## Live matrix (supervised, disposable content, not yet run)

| # | Case | Expected |
|---|---|---|
| P1–P3 | Teams chat compose, channel reply, meeting chat | Pasted once, not sent; clipboard restored |
| P4 | Teams search box | Text lands in search (documented wrong-field limit) |
| P5 | Multi-sentence with a spoken new line | One line, message not sent |
| P6 | Switch apps before release | No paste; recovery kept; clipboard unchanged |
| P7 | Hold Shift/Command at delivery | Refused; clipboard unchanged |
| P8 | Clipboard holds a Finder file or image | Refused; clipboard unchanged |
| P9 | Clipboard holds rich text from TextEdit/Safari | Pasted and restored, or refused if extra formats; record which |
| P10 | Secure Event Input on | Refused |
| P11 | Teams sign-in password field, if reachable | Refused; otherwise record as a known gap |
| P12 | Teams relaunched during transcription | Refused (launch time differs) |
| P13 | Teams non-text area focused | Nothing pasted; record the data-request flag |
| P14 | Clipboard manager running | Record whether the transcript appears in its history |
| P15 | `post_to_pid` accepted by Teams | Record; if not, the route does not work in Teams |
| P16 | Non-QWERTY layout (e.g. Dvorak – QWERTY ⌘) | Command-V resolved correctly, or refused |
| R1–R7 | TextEdit, browsers, Notes, Slack, VS Code, Terminal; unlisted app without focus | Same route and result as with the option off |

Run the three commands in `CLAUDE.md` for the offline checks.
