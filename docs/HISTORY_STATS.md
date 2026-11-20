# History and statistics

History stays on this Mac in
`~/Library/Application Support/gretchen-flow/history.jsonl`, one JSON object per
line, mode 0600. Nothing is uploaded.

## Entry schema (v2)

| Field | Meaning |
|---|---|
| `id` | Unique entry ID. |
| `kind` | `dictation` or `meeting`. |
| `started_ms`, `ended_ms` | Wall-clock capture start and stop, Unix milliseconds. |
| `audio_ms` | Duration of the captured microphone samples (`samples / sample_rate`). |
| `words` | Whitespace-separated words in `text`. |
| `text` | Final transcript. |
| `segments` | Optional `[{start_ms, end_ms, text}]`, offsets relative to `started_ms` from real sample positions (meetings). |
| `app_bundle` | Optional bundle ID of the destination app captured before key release. |

Lines written by earlier releases (`{"ts": seconds, "text": ...}`) are left
unchanged on disk and read back as `legacy: true` dictation entries with
`ended_ms` and `audio_ms` set to `null`. No duration is invented for them.

## Retention

New configurations keep every entry; the 10,000-entry and 8 MiB limits are
gone. Existing configured limits, including the `"max_entries": 200` written by
older releases, are preserved. Choose **Keep all history** in the History window
to remove the limit (stored as `"max_entries": null`); turning it off restores a
200-entry limit and deletes older entries. Any explicit `max_entries`, a `max_age_days` limit, `enabled: false`, or
`max_entries: 0` behave as before. New entries are appended in place; a torn
final line from an interrupted write is terminated before the next append.

## Retrieval

Reads stream the file and keep only the requested page in memory. `history_query`
returns newest-saved-first pages of at most 500 entries with optional text,
kind, and `started_ms` range filters, plus the total match count. The tray
reads only the end of the file. `history_export` streams every entry to a new
JSON or Markdown file in `~/Downloads` (or `exports/` beside the history file).

## Statistics

`history_stats(tz_offset_min)` uses the caller's current UTC offset (minutes
east) for every entry; past entries are not re-shifted for daylight saving.

- **Current streak:** consecutive active local days ending today, or ending
  yesterday when nothing has been recorded yet today.
- **Best streak:** the longest run of consecutive active days.
- **WPM:** words divided by captured-audio minutes, over non-legacy dictation
  entries with recorded audio. Captured audio includes pauses and silence at
  the start and end, so this is a speaking-session rate. Legacy entries and
  meetings are excluded.
- Also: totals, today, active days, entries per active day, and the last 30
  days of words and entries.
