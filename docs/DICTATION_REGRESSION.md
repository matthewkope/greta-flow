# Dictation reliability investigation

## Finding and bounded fix

The delivery decision treated a readable AX text selection as proof that the
`AXSelectedText` setter could insert text. These are separate capabilities. A
text field with a readable selection but no writable setter was assigned the
native route at recording start, then rejected after successful recognition.
This explains one app/field-dependent way to see listening followed by no text;
it does **not** establish that this was the cause of the reported live incident.

History comparison:

- `999e4f4` inserted via synthetic typing, without the later AX setter requirement.
- `543c92f` introduced captured-element/selection native insertion and required a
  writable setter only at delivery.
- `50d6539` restored capture-time typing for unsupported roles or missing
  selections, but a readable selection still selected native insertion even
  when its setter was unsupported.

The smallest counterfactual is to vary only setter support while keeping the
same process, field, selection, transcript, and foreground state. The new
executable backend test failed on the old route with `setter unsupported`, then
passed after capability-aware capture. A second test failed because an AX
capability-query error was not checked at capture; it now rejects capture.
All 11 existing insertion tests remained green, and four added tests pass.

The fix chooses typing **at capture**, only for a definitively unsupported or
non-writable setter. It preserves the readable element/selection as additional
delivery guards rather than degrading to process-only targeting. Writable native
insertion still preserves paragraphs. Typing still flattens line breaks and
controls, never sends Return, and requires the original external foreground
process and non-secure input. No second route is attempted after a native write
fails or becomes uncertain. There are no new dependencies or changed defaults.

Disconfirming checks: a writable native target still uses native insertion;
losing its setter later does not authorize typing; capability-query errors,
changed element/caret, foreground changes, secure input, and unknown focus
reject delivery/capture. Existing cancellation, stale-result, recovery, and
one-attempt tests remain applicable.

## Activation, release, and masking conditions

Inspection traced these separately; no native input events were synthesized:

| Stage | Path / distinguishing evidence | What can mask success |
| --- | --- | --- |
| Activation | Registered accelerators and bare-modifier flags call `on_shortcut`; hold-mode press queues recording | Model not ready opens setup; processing suppresses a new start; event-tap permission/failure prevents activation |
| Listening | `start_recording` queues microphone start before AX capture and sets recording state | The indicator is not acknowledgement that the microphone opened; microphone errors are logged by the recorder |
| Release | Hold-mode release while recording calls `stop_and_transcribe`, clears recording, queues stop, and sets transcribing state | Toggle mode intentionally ignores release; a missing OS release event is not ruled out by offline tests |
| Audio/recognition | Stop reply has a five-second timeout; short/invalid/silent audio returns before inference | Listening can have appeared even for failed or too-short capture; empty recognition produces no insertion |
| Focus capture | Capture is dispatched to the main thread, resolved against release time, and never retargeted after release | Missing/late AX context means recognition can complete without a safe destination |
| Delivery | Session identity and one-attempt rules precede target validation/write | A successful transcript can be retained for recovery rather than inserted if focus/caret changed or insertion failed |

Added transcript-free diagnostics distinguish queued recording start, accepted
release, capture failure, stop timeout, too-short capture, and empty recognition.
Existing pipeline timing differentiates `inserted`, `recoverable`, silence, and
recognition failure. These diagnostics do not imply an audio or insertion
acknowledgement. No activation-mode or release behavior was changed without a
reproduction of a fault there. Clicking the app's menu is not a separate
push-to-talk recording control in this checkout; the exact reported physical
trigger still needs live confirmation.

## Validation limits and live follow-up

Local validation passed: `cargo fmt --check`, locked all-target `cargo check`,
locked all-target Clippy with `-D warnings`, and locked all-target tests (94 app,
36 ASR benchmark, 76 core benchmark, and 51 review benchmark tests). Cargo used
an empty ignored `desktop/parakeet/staging/` directory for offline checks, as
documented in `INSERTION_FALLBACK.md`; this is not a runnable app bundle.

A non-prompting macOS probe reported Accessibility trusted and Input Monitoring
allowed for the probe process. A focused-element query nevertheless returned
`-25204` (`kAXErrorCannotComplete`). That is not evidence of the installed app's
permission state. No installed app, personal settings, permissions, dependencies,
or build tooling were modified. No microphone recording or real-app/browser
insertion was performed. The backend tests simulate the OS capability boundary;
they do not prove browser-specific AX attributes or event consumption.

A signed-app field check remains necessary, using disposable text in TextEdit,
a browser input, textarea, and contenteditable editor, and a terminal. For each:

1. Record the exact trigger and hold/toggle mode. Verify start and release are
   both observed, and separate the listening indicator from actual audio capture.
2. Dictate for more than a second, keeping focus/caret fixed. Check recognition
   completion and whether delivery reports inserted or recoverable.
3. Compare writable native fields with readable-selection/non-writable-setter
   fields and unsupported-role targets. Check selection replacement and Unicode;
   typing routes intentionally flatten newlines.
4. Move the caret or focus to another field before completion, switch apps,
   enter secure input, and cancel. Verify guarded delivery refuses unsafe writes
   and recovery follows existing policy; never automatically retry uncertainty.
5. Repeat with the same field and an ordinary accelerator versus Fn/Globe to
   distinguish input-tap activation/release problems from delivery capability.

If listening never ends, investigate release dispatch rather than this setter
fix. If recognition completes but no text appears, inspect capture/delivery
outcomes first. If no usable audio was captured, investigate microphone start,
duration, and silence gating rather than changing insertion policy.

## Missing system-wide focus (AXFocusedUIElement, -25212)

Supervised log evidence from a raw development build of 200d444 showed accepted
releases and completed recognition followed by `destination capture failed:
Accessibility attribute unavailable (AXFocusedUIElement, -25212)` and a
recoverable outcome. The user reported success in TextEdit and a browser but not
in the Teams app; the log has no app identifier, so per-attempt correlation with
Teams is not established.

Capture now treats a system-wide no-value/unsupported focused element as a reason
to ask the live foreground application element (not our own process) for its
`AXFocusedUIElement`, then requires the same process to still be foreground. The
returned element goes through the unchanged role, secure-field, selection,
setter-capability, foreground and secure-input guards. Errors other than
no-value/unsupported, absent focus in both queries, or a foreground change fail
closed. A frontmost application alone is never treated as a destination.

Proven offline only (`cargo test --locked inject`, simulated AX boundary).

Supervised attempts in Teams on a raw development build of b0f5c1c (SHA-256
`8dcbb21f…5680`) accepted release and completed recognition, then reported no
focused destination and a recoverable outcome. A separate probe showed Teams
returning -25212 for both the system-wide and application focus queries, while
TextEdit and a browser exposed editable focused fields. Teams therefore does not
expose a safe destination, and automatic insertion is intentionally refused
there. Recognized text follows the existing recovery/history policy. Earlier
releases (v0.2.0–v0.3.0) typed blindly via HID without a captured target; that
behavior is not reinstated. This release does not claim Teams support or
universal compatibility.

Remaining live checks on this head (the 200d444 TextEdit/browser successes do
not carry over): insertion in TextEdit and a browser field, focus/app change and
secure input before release, cancellation, recovery of a refused transcript, a
non-executing Terminal check, and permission persistence on the signed bundle.
