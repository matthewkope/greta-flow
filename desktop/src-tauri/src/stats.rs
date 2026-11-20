//! Usage statistics over history entries.
//!
//! Semantics:
//! - Days are calendar days at a fixed UTC offset supplied by the caller
//!   (minutes east of UTC, clamped to ±14 h). Every entry is bucketed by its
//!   `started_ms` with that one offset; past entries are not re-shifted for DST.
//! - `current_streak_days` counts consecutive active days ending today, or
//!   ending yesterday when nothing has been recorded yet today; otherwise 0.
//! - `best_streak_days` is the longest run of consecutive active days.
//! - `wpm` is total words divided by total captured-audio minutes, over
//!   non-legacy dictation entries with a positive `audio_ms`. Captured audio
//!   includes pauses and leading/trailing silence. Legacy entries (no recorded
//!   duration) and meetings are excluded; `None` when nothing qualifies.
use crate::history::{Entry, Kind};
use serde::Serialize;
use std::collections::BTreeMap;

const DAY_MS: i64 = 86_400_000;
const MAX_TZ_MIN: i32 = 14 * 60;
pub const RECENT_DAYS: usize = 30;

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct DayTotal {
    /// Local calendar date, `YYYY-MM-DD`.
    pub date: String,
    pub words: u64,
    pub entries: u64,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Stats {
    pub tz_offset_min: i32,
    pub total_entries: u64,
    pub total_words: u64,
    pub dictation_count: u64,
    pub meeting_count: u64,
    /// Entries saved before durations were recorded.
    pub legacy_entries: u64,
    pub active_days: u64,
    /// Mean entries per active day.
    pub entries_per_active_day: f64,
    pub today_words: u64,
    pub today_entries: u64,
    pub current_streak_days: u64,
    pub best_streak_days: u64,
    pub wpm: Option<f64>,
    /// Entries and audio contributing to `wpm`.
    pub wpm_entries: u64,
    pub wpm_audio_ms: u64,
    pub first_ms: Option<u64>,
    pub last_ms: Option<u64>,
    /// The last 30 local days ending today, oldest first, including empty days.
    pub recent_days: Vec<DayTotal>,
}

pub fn clamp_tz(tz_offset_min: i32) -> i32 {
    tz_offset_min.clamp(-MAX_TZ_MIN, MAX_TZ_MIN)
}

/// Local day number (days since 1970-01-01 at the given offset).
pub fn local_day(ms: u64, tz_offset_min: i32) -> i64 {
    let local = ms as i64 + i64::from(clamp_tz(tz_offset_min)) * 60_000;
    local.div_euclid(DAY_MS)
}

/// `HH:MM:SS` at the given offset.
pub fn local_time(ms: u64, tz_offset_min: i32) -> String {
    let local = ms as i64 + i64::from(clamp_tz(tz_offset_min)) * 60_000;
    let secs = local.rem_euclid(DAY_MS) / 1000;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// `YYYY-MM-DD` for a day number (proleptic Gregorian; H. Hinnant's algorithm).
pub fn civil_date(day: i64) -> String {
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Streaming statistics: memory grows only with the number of active days.
pub struct Accumulator {
    tz: i32,
    days: BTreeMap<i64, (u64, u64)>,
    stats: Stats,
}
impl Accumulator {
    pub fn new(tz_offset_min: i32) -> Self {
        let tz = clamp_tz(tz_offset_min);
        Self {
            tz,
            days: BTreeMap::new(),
            stats: Stats {
                tz_offset_min: tz,
                ..Default::default()
            },
        }
    }
    pub fn push(&mut self, e: &Entry) {
        let s = &mut self.stats;
        s.total_entries += 1;
        s.total_words += e.words;
        match e.kind {
            Kind::Dictation => s.dictation_count += 1,
            Kind::Meeting => s.meeting_count += 1,
        }
        if e.legacy {
            s.legacy_entries += 1;
        }
        if let Some(ms) = e.audio_ms.filter(|&ms| ms > 0) {
            if e.kind == Kind::Dictation && !e.legacy {
                s.wpm_entries += 1;
                s.wpm_audio_ms += ms;
                // Words are summed separately so entries without audio don't count.
                s.wpm = Some(s.wpm.unwrap_or(0.) + e.words as f64);
            }
        }
        s.first_ms = Some(s.first_ms.map_or(e.started_ms, |f| f.min(e.started_ms)));
        s.last_ms = Some(s.last_ms.map_or(e.started_ms, |l| l.max(e.started_ms)));
        let day = self
            .days
            .entry(local_day(e.started_ms, self.tz))
            .or_default();
        day.0 += e.words;
        day.1 += 1;
    }
    pub fn finish(mut self, now_ms: u64) -> Stats {
        let today = local_day(now_ms, self.tz);
        let s = &mut self.stats;
        // `wpm` held the qualifying word total until now.
        s.wpm = s
            .wpm
            .filter(|_| s.wpm_audio_ms > 0)
            .map(|words| words / (s.wpm_audio_ms as f64 / 60_000.));
        s.active_days = self.days.len() as u64;
        if s.active_days > 0 {
            s.entries_per_active_day = s.total_entries as f64 / s.active_days as f64;
        }
        if let Some(&(words, entries)) = self.days.get(&today) {
            s.today_words = words;
            s.today_entries = entries;
        }
        let mut run = 0u64;
        let mut prev: Option<i64> = None;
        for &day in self.days.keys() {
            run = if prev == Some(day - 1) { run + 1 } else { 1 };
            s.best_streak_days = s.best_streak_days.max(run);
            prev = Some(day);
        }
        let mut day = if self.days.contains_key(&today) {
            today
        } else {
            today - 1
        };
        while self.days.contains_key(&day) {
            s.current_streak_days += 1;
            day -= 1;
        }
        s.recent_days = (0..RECENT_DAYS as i64)
            .rev()
            .map(|back| {
                let day = today - back;
                let (words, entries) = self.days.get(&day).copied().unwrap_or_default();
                DayTotal {
                    date: civil_date(day),
                    words,
                    entries,
                }
            })
            .collect();
        self.stats
    }
}

/// Statistics for an in-memory set of entries.
#[allow(dead_code)]
pub fn compute(entries: &[Entry], tz_offset_min: i32, now_ms: u64) -> Stats {
    let mut acc = Accumulator::new(tz_offset_min);
    for e in entries {
        acc.push(e);
    }
    acc.finish(now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    // 2023-11-14 22:13:20 UTC
    const T0: u64 = 1_700_000_000_000;
    const D: u64 = DAY_MS as u64;

    fn dictation(text: &str, at: u64, audio_ms: u64) -> Entry {
        Entry::new(Kind::Dictation, at, at + audio_ms, audio_ms, text)
    }
    fn legacy(text: &str, at: u64) -> Entry {
        let mut e = dictation(text, at, 0);
        e.ended_ms = None;
        e.audio_ms = None;
        e.legacy = true;
        e
    }

    #[test]
    fn calendar_helpers() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(-1), "1969-12-31");
        assert_eq!(civil_date(local_day(T0, 0)), "2023-11-14");
        assert_eq!(civil_date(19_782), "2024-02-29");
        // +2h moves 22:13 UTC into the next local day; -8h stays.
        assert_eq!(civil_date(local_day(T0, 120)), "2023-11-15");
        assert_eq!(civil_date(local_day(T0, -480)), "2023-11-14");
        assert_eq!(local_time(T0, 0), "22:13:20");
        assert_eq!(local_time(T0, -480), "14:13:20");
        assert_eq!(clamp_tz(10_000), 840);
    }

    #[test]
    fn wpm_uses_only_measured_dictation_audio() {
        let meeting = Entry::new(Kind::Meeting, T0, T0 + 60_000, 60_000, "a ".repeat(500));
        let entries = vec![
            // 30 words over 15 s and 10 words over 5 s => 40 words / (20 s) = 120 wpm.
            dictation(&"w ".repeat(30), T0, 15_000),
            dictation(&"w ".repeat(10), T0 + 1, 5_000),
            legacy(&"w ".repeat(100), T0 + 2),
            dictation("no audio", T0 + 3, 0),
            meeting,
        ];
        let s = compute(&entries, 0, T0);
        assert_eq!(s.wpm, Some(120.));
        assert_eq!(s.wpm_entries, 2);
        assert_eq!(s.wpm_audio_ms, 20_000);
        assert_eq!(s.total_words, 30 + 10 + 100 + 2 + 500);
        assert_eq!(
            (s.dictation_count, s.meeting_count, s.legacy_entries),
            (4, 1, 1)
        );
        assert_eq!(compute(&[legacy("x", T0)], 0, T0).wpm, None);
    }

    #[test]
    fn streaks_follow_local_days() {
        // Active: day0, day1, day2 (run of 3), gap, day5, day6 (today).
        let at = |day: u64| T0 + day * D;
        let entries: Vec<_> = [0, 1, 2, 5, 6]
            .into_iter()
            .map(|d| dictation("one two", at(d), 1_000))
            .collect();
        let s = compute(&entries, 0, at(6));
        assert_eq!((s.current_streak_days, s.best_streak_days), (2, 3));
        assert_eq!(s.active_days, 5);
        assert_eq!((s.today_words, s.today_entries), (2, 1));
        // Nothing yet today: the streak through yesterday still counts.
        let s = compute(&entries, 0, at(7));
        assert_eq!((s.current_streak_days, s.today_entries), (2, 0));
        // A missed day breaks it.
        assert_eq!(compute(&entries, 0, at(8)).current_streak_days, 0);
        let empty = compute(&[], 0, at(8));
        assert_eq!((empty.current_streak_days, empty.best_streak_days), (0, 0));
        assert_eq!((empty.wpm, empty.first_ms), (None, None));
    }

    #[test]
    fn timezone_changes_day_boundaries() {
        // 22:13 and 23:30 UTC are the same UTC day but different days at +60 min.
        let a = dictation("a", T0, 1_000);
        let b = dictation("b", T0 + 77 * 60_000, 1_000);
        assert_eq!(compute(&[a.clone(), b.clone()], 0, T0).active_days, 1);
        let s = compute(&[a, b], 60, T0 + 77 * 60_000);
        assert_eq!((s.active_days, s.current_streak_days), (2, 2));
    }

    #[test]
    fn recent_days_window_ends_today() {
        let s = compute(&[dictation("x y z", T0, 1_000)], 0, T0 + 2 * D);
        assert_eq!(s.recent_days.len(), RECENT_DAYS);
        assert_eq!(s.recent_days.last().unwrap().date, "2023-11-16");
        assert_eq!(s.recent_days[RECENT_DAYS - 3].date, "2023-11-14");
        assert_eq!(s.recent_days[RECENT_DAYS - 3].words, 3);
        assert_eq!(s.first_ms, Some(T0));
    }
}
