# Paste everywhere in Greta Flow 0.6.0

Dictation uses one Command-V in the external app where recording began. A
browser editor can handle its usual paste and input events even when macOS
Accessibility (AX) reports no caret, returns an error, or would accept a
selection write without updating the page. There is no app list.

**Settings → Paste everywhere** is on by default. The setting applies from the
next recording. The existing `compatibility_paste` key is still used. An absent
key enables paste, an explicit `false` persists across restarts, and a malformed
value leaves paste disabled without resetting the rest of the configuration.
An older version removed the key when unchecked, so that state cannot be
distinguished from an untouched default.

With the switch off, Greta uses its previous captured AX selection or
guarded typing routes and never reads the clipboard for dictation. The setup
practice box still receives an internal event. Clicking a Recent item still
uses the old routes. Manual Copy replaces the clipboard as usual.

## What happens during a dictation

1. At shortcut press Greta binds the external foreground process, plus its
   bundle ID and launch time when macOS reports them. It refuses a changed
   instance, Greta itself, a password field identified by AX, or Secure Event
   Input. If another process owns the focused field (an app's helper or a
   floating panel), Greta does not paste: it writes to a writable AX caret as
   with the switch off, keeping line breaks, and otherwise refuses. It never
   activates an app. This also holds between starting and stopping a toggle
   recording. If available, Greta retains the original AX or typing target as
   a fallback.
2. After recognition the worker waits up to 400 ms for held keys to clear.
   Greta checks the current layout for a Command-V key and rechecks keys,
   focus safety and app identity around the clipboard operations. A stuck key,
   missing V, layout change, or another paste still settling stops delivery.
   Cancellation, expiration and superseded sessions still prevent insertion.
3. On the main thread Greta checks every item's types before reading payloads.
   It prepares a complete in-memory copy in item order, including plain text,
   rich text, images, file references and application-specific types. The
   limits are 256 items, 64 MiB total and 250 ms. An individual synchronous
   AppKit read can take longer or materialize a larger representation before
   Greta can check it. The snapshot is never logged or saved to disk.
4. If the clipboard is concealed, transient, too large, too slow or cannot
   be fully prepared, Greta leaves it untouched. It tries only the previously
   captured, still-valid AX or typing route. Without a safe fallback, the
   text stays in recovery. A concurrent copy during snapshot or publication,
   a write failure or a refused post does not trigger another delivery.
5. Greta publishes a local-only lazy plain-text item tagged
   `org.nspasteboard.TransientType` and `org.nspasteboard.ConcealedType`.
   It checks clipboard ownership, the offer deadline and the destination
   before posting one Command-V down/up pair. It never sends Return or
   automatically retries. Line breaks, tabs and control characters become
   spaces, including on the fallback when paste is enabled. History and
   recovery keep the original transcript.
6. The first reader can request the transcript for 1.5 seconds after
   publication. About 500 ms after a timely request, Greta restores the
   snapshot. If nothing requests the text, Greta withdraws it at the deadline
   and waits another two seconds before restoring. This gives a queued paste
   time to drain without receiving the old clipboard. Main-loop delays can
   postpone cleanup. Orderly quit shortens either wait and restores immediately.
   On every path, a newer clipboard generation takes precedence.

## Privacy, recovery and limits

- Any app or clipboard manager can request the transcript and may retain it
  despite the markers. Once supplied, macOS can serve it again until cleanup.
  The temporary item is excluded from Universal Clipboard. Normal local
  history settings still apply.
- **Not pasted** appears in the menu bar on refusal or no request. Click
  **Not pasted — copy last dictation** in the tray to copy the in-memory text
  before the next recording, cancellation or recovery expiry (about two
  minutes from capture). With history enabled, **History → Copy** also works.
  Check the destination before manually pasting, especially in a terminal.
- A clipboard utility may be the first reader. A request cannot prove that
  the app inserted anything. Check the field if the site intercepts paste.
  The outcome is `compatibility_paste_sent_unconfirmed`. The content-free
  `compatibility_paste_cleanup` log records `data_requested`, `restore`
  (`Restored`, `LeftUserCopy`, or `WriteFailed`) and
  `previous_clipboard_restored`.
- Paste binds an app instance, not a particular field. Focus may move within
  the app. A password field hidden from both AX and Secure Input is
  undetectable. macOS cannot freeze focus or secure state after the final
  check. A global event can follow a last-instant app switch.
- AppKit has no atomic conditional replacement. A copy racing a change-count
  check and the following clear, write or chord can be lost, mixed with a
  write or pasted instead. An unusually late paste can still fetch restored
  or newer data, especially after an early reader or quit. A crash or failed
  restore write can lose the previous clipboard. Restoring data changes the
  clipboard count and cannot recreate a live provider owned by another app.

## Evidence run for the separate test build

Offline Rust tests use a fake destination, clipboard and clock. They exercise
both route choices and cleanup without interacting with a real app. They
cannot validate macOS event delivery. The following live checks are pending.

Use the separate **test-build** identity with disposable clipboard contents,
neutral speech and isolated, unsent fields. Avoid competing recorder hotkeys.
Do not use real accounts, chats, messages, login sites, Google Docs or Teams.
The older accelerator-only `compatpaste-build` is a separate experiment with
its own storage and permissions.

1. From the repository root run `bash tools/paste-test/serve.sh`. It stages
   a checksum-checked Preact build from the npm cache or registry in a
   temporary directory and serves the fixture on two loopback ports. Open
   the printed URL in Safari and a Chromium browser. Stop the server
   with Control-C when done.
2. Run the test bundle's executable with `GRETA_TEST_PASTE=pid` for
   process-targeted posting and separately with `GRETA_TEST_PASTE=hid` for
   HID event posting. Restart between methods. Each dictation uses only one
   method. The ordinary build ignores the override and currently uses
   process-targeted posting. Record which method passes before finalizing
   the shipping choice.
3. For each browser and method, reload and dictate a short phrase once in
   each of the six empty fields. Record browser version, method, visible
   value, paste and input counts and any Return events. Expect one copy,
   one paste and input, zero Returns. Verify the Preact state readout updates
   once to the same value. The shadow field and second-origin iframe report
   events to the same page log.
4. Repeat in a blank TextEdit document and a disposable Terminal prompt.
   Confirm one copy, no extra line and no executed command. Clear the
   prompt without submitting. Check shortcut release, a switch to another
   app during recording, and a no-request target. Check the recovery notice
   and manual copy. A manager may mask a no-request result.
5. Compare the before/after clipboard items and representations for plain
   text, rich text, an image and several copied disposable files. Include
   no-request cleanup and a newer copy. Test oversized and concealed dummy
   items with a safe fallback. Check that disabling paste survives a restart
   and leaves the clipboard alone. Record observations separately from logs.
