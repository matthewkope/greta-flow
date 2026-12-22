//! Local, append-only conversation history with bounded retrieval.
//!
//! One persistence owner thread orders appends, clears, retention, reads,
//! statistics, and exports. Entries are JSON lines in `history.jsonl`. Version 2
//! entries carry timing metadata; legacy `{ts,text}` lines from earlier
//! releases are read back unchanged and are never given fabricated durations.
//!
//! The default policy keeps every entry. Reads stream the file and hold at most
//! one page (or the requested tail) in memory, so a long history does not need
//! deleting to keep memory bounded.
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Sender, SyncSender},
        OnceLock,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Count limit restored when the user turns "Keep all history" off.
pub const DEFAULT_LIMIT: usize = 200;
/// Largest page a single query returns.
pub const MAX_PAGE: usize = 500;
const DEFAULT_PAGE: usize = 50;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Policy {
    pub enabled: bool,
    /// `None` (missing or `null`) keeps every entry. `Some(0)` disables storage.
    pub max_entries: Option<usize>,
    pub max_age_days: u64,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entries: None,
            max_age_days: 0,
        }
    }
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Retention {
    pub saving: bool,
    pub limit: Option<usize>,
}
impl Policy {
    fn stores(&self) -> bool {
        self.enabled && self.max_entries != Some(0)
    }
    pub fn retention(&self) -> Retention {
        Retention {
            saving: self.stores(),
            limit: self.max_entries,
        }
    }
    /// Apply "Keep all history"; `None` when saving is off, which this never re-enables.
    pub fn with_keep_all(&self, keep_all: bool) -> Option<Policy> {
        self.stores().then(|| Policy {
            max_entries: (!keep_all).then_some(DEFAULT_LIMIT),
            ..self.clone()
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Dictation,
    Meeting,
}

/// A timestamped piece of an entry. Offsets are relative to `Entry::started_ms`
/// and come from real captured sample positions.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    /// Wall-clock capture start, Unix milliseconds.
    pub started_ms: u64,
    /// Wall-clock capture stop, Unix milliseconds. `None` only for legacy lines.
    pub ended_ms: Option<u64>,
    /// Duration of the captured audio samples. `None` only for legacy lines.
    pub audio_ms: Option<u64>,
    /// Whitespace-separated words in `text`.
    pub words: u64,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segments: Option<Vec<Segment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_bundle: Option<String>,
    /// True for pre-v2 `{ts,text}` lines, which have no duration metadata.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub legacy: bool,
}
impl Entry {
    pub fn new(
        kind: Kind,
        started_ms: u64,
        ended_ms: u64,
        audio_ms: u64,
        text: impl Into<String>,
    ) -> Self {
        let text = text.into();
        Self {
            id: new_id(started_ms),
            kind,
            started_ms,
            ended_ms: Some(ended_ms),
            audio_ms: Some(audio_ms),
            words: word_count(&text),
            text,
            segments: None,
            app_bundle: None,
            legacy: false,
        }
    }
    // Builders for meeting capture, which records timestamped segments.
    #[allow(dead_code)]
    pub fn with_segments(mut self, segments: Vec<Segment>) -> Self {
        self.segments = Some(segments);
        self
    }
    #[allow(dead_code)]
    pub fn with_app_bundle(mut self, bundle: impl Into<String>) -> Self {
        self.app_bundle = Some(bundle.into());
        self
    }
}

#[derive(Deserialize)]
struct LegacyLine {
    ts: u64,
    text: String,
}

pub fn word_count(text: &str) -> u64 {
    text.split_whitespace().count() as u64
}

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn new_id(started_ms: u64) -> String {
    static SEQ: OnceLock<AtomicU64> = OnceLock::new();
    let seq = SEQ.get_or_init(|| {
        let seed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        AtomicU64::new(u64::from(seed) ^ (u64::from(std::process::id()) << 32))
    });
    format!(
        "{started_ms:013}-{:08x}",
        seq.fetch_add(1, Ordering::Relaxed) & 0xffff_ffff
    )
}

/// Parse one stored line: a v2 entry, or a legacy `{ts,text}` line.
fn parse_line(line: &str) -> Option<Entry> {
    if let Ok(entry) = serde_json::from_str::<Entry>(line) {
        return Some(entry);
    }
    let old = serde_json::from_str::<LegacyLine>(line).ok()?;
    Some(Entry {
        id: format!("legacy-{}-{:016x}", old.ts, fnv1a(&old.text)),
        kind: Kind::Dictation,
        started_ms: old.ts.saturating_mul(1000),
        ended_ms: None,
        audio_ms: None,
        words: word_count(&old.text),
        text: old.text,
        segments: None,
        app_bundle: None,
        legacy: true,
    })
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn history_path() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(crate::config::storage_name())
        .join("history.jsonl")
}

/// Filters for a newest-first page of history.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Query {
    pub offset: usize,
    /// Clamped to 1..=`MAX_PAGE`; 0 means the default page size.
    pub limit: usize,
    /// Case-insensitive substring of the text.
    pub text: Option<String>,
    pub kind: Option<Kind>,
    /// Inclusive lower bound on `started_ms`.
    pub from_ms: Option<u64>,
    /// Exclusive upper bound on `started_ms`.
    pub to_ms: Option<u64>,
}
impl Query {
    fn limit(&self) -> usize {
        match self.limit {
            0 => DEFAULT_PAGE,
            n => n.min(MAX_PAGE),
        }
    }
    fn matches(&self, e: &Entry, needle: Option<&str>) -> bool {
        self.kind.is_none_or(|k| k == e.kind)
            && self.from_ms.is_none_or(|from| e.started_ms >= from)
            && self.to_ms.is_none_or(|to| e.started_ms < to)
            && needle.is_none_or(|n| e.text.to_lowercase().contains(n))
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Page {
    /// Newest saved first.
    pub entries: Vec<Entry>,
    /// Number of entries matching the filters.
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Json,
    Markdown,
}

struct Store {
    path: PathBuf,
    policy: Policy,
}
impl Store {
    fn visible(&self, e: &Entry, now: u64) -> bool {
        let age = self.policy.max_age_days.saturating_mul(86_400_000);
        age == 0 || now.saturating_sub(e.started_ms) <= age
    }
    /// Stream every stored line in file order; unparsable lines are skipped.
    fn scan(&self, mut f: impl FnMut(Entry)) -> std::io::Result<()> {
        if !self.policy.stores() {
            return Ok(());
        }
        let file = match fs::File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let now = now_ms();
        for line in BufReader::new(file).lines() {
            let Ok(line) = line else { continue };
            if let Some(entry) = parse_line(&line) {
                if self.visible(&entry, now) {
                    f(entry);
                }
            }
        }
        Ok(())
    }
    fn append(&mut self, entry: Entry) -> std::io::Result<()> {
        if !self.policy.stores() {
            return Ok(());
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .mode(0o600)
            .open(&self.path)?;
        let len = file.metadata()?.len();
        let mut line = serde_json::to_vec(&entry)?;
        line.push(b'\n');
        if len > 0 {
            // Repair a torn final line from an interrupted write so this entry
            // is not concatenated onto it.
            let mut last = [0u8];
            file.seek(SeekFrom::Start(len - 1))?;
            file.read_exact(&mut last)?;
            if last[0] != b'\n' {
                line.insert(0, b'\n');
            }
        }
        file.write_all(&line)?;
        file.sync_data()?;
        if self.policy.max_entries.is_some() {
            self.prune()?;
        }
        Ok(())
    }
    /// Apply explicit count/age limits by streaming into a replacement file.
    /// Lines that fail to parse are preserved rather than deleted.
    fn prune(&self) -> std::io::Result<()> {
        if !self.policy.stores()
            || (self.policy.max_entries.is_none() && self.policy.max_age_days == 0)
            || !self.path.exists()
        {
            return Ok(());
        }
        let now = now_ms();
        let keep = |line: &str| parse_line(line).map(|entry| self.visible(&entry, now));
        let mut visible = 0usize;
        for line in BufReader::new(fs::File::open(&self.path)?).lines() {
            if keep(&line?) == Some(true) {
                visible += 1;
            }
        }
        let skip = self
            .policy
            .max_entries
            .map_or(0, |cap| visible.saturating_sub(cap));
        let mut index = 0usize;
        let mut removed = false;
        let temp = self
            .path
            .with_extension(format!("{}.tmp", std::process::id()));
        let result = (|| {
            use std::os::unix::fs::OpenOptionsExt;
            let mut out = std::io::BufWriter::new(
                fs::OpenOptions::new()
                    .create(true)
                    .truncate(true)
                    .write(true)
                    .mode(0o600)
                    .open(&temp)?,
            );
            for line in BufReader::new(fs::File::open(&self.path)?).lines() {
                let line = line?;
                let retain = match keep(&line) {
                    Some(true) => {
                        index += 1;
                        index > skip
                    }
                    Some(false) => false,
                    None => !line.trim().is_empty(),
                };
                if retain {
                    out.write_all(line.as_bytes())?;
                    out.write_all(b"\n")?;
                } else {
                    removed = true;
                }
            }
            let file = out.into_inner().map_err(|e| e.into_error())?;
            file.sync_all()?;
            if removed {
                fs::rename(&temp, &self.path)?;
            } else {
                fs::remove_file(&temp)?;
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        result
    }
    fn clear(&self) -> std::io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
    fn configure(&mut self, policy: Policy) -> std::io::Result<()> {
        self.policy = policy;
        if !self.policy.stores() {
            return self.clear();
        }
        self.prune()
    }
    /// Texts of the newest `n` entries, newest first, reading only the file tail.
    fn recent(&self, n: usize) -> std::io::Result<Vec<String>> {
        if n == 0 || !self.policy.stores() {
            return Ok(vec![]);
        }
        let mut file = match fs::File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        const CHUNK: u64 = 64 * 1024;
        let now = now_ms();
        let mut pos = file.metadata()?.len();
        let mut carry: Vec<u8> = Vec::new();
        let mut out = Vec::new();
        let take = |line: &[u8], out: &mut Vec<String>| {
            if let Some(entry) = std::str::from_utf8(line).ok().and_then(parse_line) {
                if self.visible(&entry, now) {
                    out.push(entry.text);
                }
            }
        };
        while pos > 0 && out.len() < n {
            let start = pos.saturating_sub(CHUNK);
            let mut chunk = vec![0u8; (pos - start) as usize];
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(&mut chunk)?;
            chunk.extend_from_slice(&carry);
            pos = start;
            // Everything after the first newline in this chunk is whole lines.
            let first = if pos == 0 {
                None
            } else {
                chunk.iter().position(|&b| b == b'\n')
            };
            let body_start = first.map_or(0, |i| i + 1);
            for line in chunk[body_start..].rsplit(|&b| b == b'\n') {
                if out.len() >= n {
                    break;
                }
                take(line, &mut out);
            }
            carry = match first {
                Some(i) => chunk[..i].to_vec(),
                None => Vec::new(),
            };
        }
        out.truncate(n);
        Ok(out)
    }
    fn query(&self, q: &Query) -> std::io::Result<Page> {
        let limit = q.limit();
        let needle = q
            .text
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_lowercase);
        let needle = needle.as_deref();
        let mut total = 0usize;
        self.scan(|e| {
            if q.matches(&e, needle) {
                total += 1;
            }
        })?;
        // Newest-first [offset, offset+limit) is file-order [lo, hi).
        let hi = total.saturating_sub(q.offset);
        let lo = hi.saturating_sub(limit);
        let mut entries = Vec::with_capacity(hi - lo);
        let mut index = 0usize;
        if hi > lo {
            self.scan(|e| {
                if q.matches(&e, needle) {
                    if (lo..hi).contains(&index) {
                        entries.push(e);
                    }
                    index += 1;
                }
            })?;
        }
        entries.reverse();
        Ok(Page {
            entries,
            total,
            offset: q.offset,
            limit,
        })
    }
    fn stats(&self, tz_offset_min: i32) -> std::io::Result<crate::stats::Stats> {
        let mut acc = crate::stats::Accumulator::new(tz_offset_min);
        self.scan(|e| acc.push(&e))?;
        Ok(acc.finish(now_ms()))
    }
    fn export(&self, format: ExportFormat, tz_offset_min: i32, dest: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dest)?;
        let mut out = std::io::BufWriter::new(file);
        let mut failure: Option<std::io::Error> = None;
        let mut first = true;
        let mut day: Option<i64> = None;
        match format {
            ExportFormat::Json => write!(
                out,
                "{{\"schema\":\"greta-flow-history/2\",\"exported_ms\":{},\"tz_offset_min\":{},\"entries\":[",
                now_ms(),
                tz_offset_min
            )?,
            ExportFormat::Markdown => out.write_all(b"# Greta Flow history\n")?,
        }
        self.scan(|e| {
            if failure.is_some() {
                return;
            }
            let result = match format {
                ExportFormat::Json => (|| {
                    if !first {
                        out.write_all(b",")?;
                    }
                    out.write_all(b"\n")?;
                    serde_json::to_writer(&mut out, &e)?;
                    Ok(())
                })(),
                ExportFormat::Markdown => {
                    write_markdown_entry(&mut out, &e, tz_offset_min, &mut day)
                }
            };
            first = false;
            if let Err(err) = result {
                failure = Some(err);
            }
        })?;
        if let Some(err) = failure {
            return Err(err);
        }
        if format == ExportFormat::Json {
            out.write_all(b"\n]}\n")?;
        }
        let file = out.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()
    }
}

fn write_markdown_entry(
    out: &mut impl Write,
    e: &Entry,
    tz_offset_min: i32,
    day: &mut Option<i64>,
) -> std::io::Result<()> {
    use crate::stats::{civil_date, local_day, local_time};
    let this_day = local_day(e.started_ms, tz_offset_min);
    if *day != Some(this_day) {
        *day = Some(this_day);
        write!(out, "\n## {}\n", civil_date(this_day))?;
    }
    let kind = match e.kind {
        Kind::Dictation => "dictation",
        Kind::Meeting => "meeting",
    };
    write!(
        out,
        "\n### {} · {kind} · {} words",
        local_time(e.started_ms, tz_offset_min),
        e.words
    )?;
    if let Some(ms) = e.audio_ms {
        write!(out, " · {:.1} s", ms as f64 / 1000.)?;
    }
    if let Some(bundle) = &e.app_bundle {
        write!(out, " · {bundle}")?;
    }
    out.write_all(b"\n\n")?;
    match &e.segments {
        Some(segments) if !segments.is_empty() => {
            for s in segments {
                let at = e.started_ms + s.start_ms;
                write!(out, "- [{}] ", local_time(at, tz_offset_min))?;
                write_quoted(out, &s.text, "  ")?;
            }
        }
        _ => {
            out.write_all(b"> ")?;
            write_quoted(out, &e.text, "> ")?;
        }
    }
    Ok(())
}

fn write_quoted(out: &mut impl Write, text: &str, prefix: &str) -> std::io::Result<()> {
    let mut lines = text.lines();
    out.write_all(lines.next().unwrap_or("").as_bytes())?;
    for line in lines {
        write!(out, "\n{prefix}{line}")?;
    }
    out.write_all(b"\n")
}

enum Command {
    Append(Entry),
    Clear(Sender<()>),
    Recent(usize, Sender<Vec<String>>),
    Configure(Policy, Sender<()>),
    Query(Query, Sender<Page>),
    Stats(i32, Sender<crate::stats::Stats>),
    Export(ExportFormat, i32, PathBuf, Sender<Result<(), String>>),
}
fn spawn(path: PathBuf) -> SyncSender<Command> {
    let (tx, rx) = mpsc::sync_channel(64);
    std::thread::spawn(move || {
        let mut store = Store {
            path,
            policy: Policy::default(),
        };
        loop {
            let command = match rx.recv_timeout(Duration::from_secs(60)) {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if let Err(e) = store.prune() {
                        log::warn!("history retention failed: {}", e.kind());
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let started = std::time::Instant::now();
            let result = match command {
                Command::Append(entry) => store.append(entry),
                Command::Clear(reply) => {
                    let result = store.clear();
                    let _ = reply.send(());
                    result
                }
                Command::Configure(policy, reply) => {
                    let result = store.configure(policy);
                    let _ = reply.send(());
                    result
                }
                Command::Recent(n, reply) => {
                    let result = store.recent(n);
                    let _ = reply.send(result.as_ref().cloned().unwrap_or_default());
                    result.map(|_| ())
                }
                Command::Query(q, reply) => store.query(&q).map(|page| {
                    let _ = reply.send(page);
                }),
                Command::Stats(tz, reply) => store.stats(tz).map(|stats| {
                    let _ = reply.send(stats);
                }),
                Command::Export(format, tz, dest, reply) => {
                    let result = store.export(format, tz, &dest);
                    if result.is_err() {
                        let _ = fs::remove_file(&dest);
                    }
                    let _ = reply.send(result.as_ref().map(|_| ()).map_err(|e| e.to_string()));
                    result
                }
            };
            log::debug!(
                "history_operation ms={:.3}",
                started.elapsed().as_secs_f64() * 1000.
            );
            if let Err(e) = result {
                log::warn!("history operation failed: {}", e.kind());
            }
        }
    });
    tx
}
fn owner() -> &'static SyncSender<Command> {
    static OWNER: OnceLock<SyncSender<Command>> = OnceLock::new();
    OWNER.get_or_init(|| spawn(history_path()))
}
/// Queue an entry for persistence without blocking the caller.
pub fn append_entry(entry: Entry) {
    if owner().try_send(Command::Append(entry)).is_err() {
        log::warn!("history queue full or unavailable");
    }
}
/// Wait until every entry queued before this call has been written.
pub fn flush() {
    let (tx, rx) = mpsc::channel();
    if owner().send(Command::Recent(0, tx)).is_ok() {
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }
}
pub fn clear() {
    let (tx, rx) = mpsc::channel();
    if owner().send(Command::Clear(tx)).is_ok() {
        let _ = rx.recv_timeout(Duration::from_secs(1));
    }
}
pub fn configure(policy: Policy) {
    let (tx, rx) = mpsc::channel();
    if owner().send(Command::Configure(policy, tx)).is_ok() {
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }
}
pub fn recent(n: usize) -> Vec<String> {
    let (tx, rx) = mpsc::channel();
    if owner().try_send(Command::Recent(n, tx)).is_err() {
        return vec![];
    }
    rx.recv_timeout(Duration::from_millis(250))
        .unwrap_or_default()
}
/// A newest-first page of entries matching `q`. Blocks; call off the main thread.
pub fn query(q: Query) -> Result<Page, String> {
    let (tx, rx) = mpsc::channel();
    owner()
        .send(Command::Query(q, tx))
        .map_err(|_| "history unavailable".to_string())?;
    rx.recv_timeout(Duration::from_secs(30))
        .map_err(|_| "history query failed".to_string())
}
/// Statistics over all retained entries. Blocks; call off the main thread.
pub fn stats(tz_offset_min: i32) -> Result<crate::stats::Stats, String> {
    let (tx, rx) = mpsc::channel();
    owner()
        .send(Command::Stats(tz_offset_min, tx))
        .map_err(|_| "history unavailable".to_string())?;
    rx.recv_timeout(Duration::from_secs(30))
        .map_err(|_| "history statistics failed".to_string())
}
/// Write every retained entry to a new private file and return its path.
/// Blocks; call off the main thread.
pub fn export_all(format: ExportFormat, tz_offset_min: i32) -> Result<PathBuf, String> {
    let dir = dirs::download_dir()
        .filter(|d| d.is_dir())
        .or_else(|| history_path().parent().map(|p| p.join("exports")))
        .ok_or("no export directory")?;
    let ext = match format {
        ExportFormat::Json => "json",
        ExportFormat::Markdown => "md",
    };
    let dest = dir.join(format!("greta-flow-history-{}.{ext}", now_ms()));
    let (tx, rx) = mpsc::channel();
    owner()
        .send(Command::Export(format, tz_offset_min, dest.clone(), tx))
        .map_err(|_| "history unavailable".to_string())?;
    rx.recv_timeout(Duration::from_secs(300))
        .map_err(|_| "history export timed out".to_string())??;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp() -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        std::env::temp_dir()
            .join(format!(
                "gretchen-history-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::SeqCst)
            ))
            .join("history.jsonl")
    }
    fn store(path: &Path, policy: Policy) -> Store {
        Store {
            path: path.to_path_buf(),
            policy,
        }
    }
    fn dictation(text: &str, started_ms: u64) -> Entry {
        Entry::new(
            Kind::Dictation,
            started_ms,
            started_ms + 3000,
            3000,
            text.to_string(),
        )
    }
    fn all(s: &Store) -> Vec<Entry> {
        let mut v = vec![];
        s.scan(|e| v.push(e)).unwrap();
        v
    }
    fn cleanup(path: &Path) {
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn keep_all_toggle_never_reenables_disabled_saving() {
        for off in [r#"{"enabled":false}"#, r#"{"max_entries":0}"#] {
            let p: Policy = serde_json::from_str(off).unwrap();
            assert!(!p.retention().saving);
            assert_eq!(p.with_keep_all(true), None);
            assert_eq!(p.with_keep_all(false), None);
        }
        let limited: Policy = serde_json::from_str(r#"{"max_entries":50}"#).unwrap();
        assert_eq!(limited.with_keep_all(true).unwrap().max_entries, None);
        assert_eq!(
            Policy::default().with_keep_all(false).unwrap().max_entries,
            Some(200)
        );
        assert_eq!(
            limited.retention(),
            Retention {
                saving: true,
                limit: Some(50)
            }
        );
    }

    #[test]
    fn new_configs_keep_everything_and_stored_limits_are_honored() {
        assert_eq!(Policy::default().max_entries, None);
        let empty: Policy = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.max_entries, None);
        let null: Policy = serde_json::from_str(r#"{"max_entries":null}"#).unwrap();
        assert_eq!(null.max_entries, None);
        let old: Policy =
            serde_json::from_str(r#"{"enabled":true,"max_entries":200,"max_age_days":0}"#).unwrap();
        assert_eq!(old.max_entries, Some(200));
        let off: Policy = serde_json::from_str(r#"{"max_entries":0}"#).unwrap();
        assert!(!off.stores());

        let path = temp();
        let mut s = store(&path, old);
        let now = now_ms();
        for i in 0..250u64 {
            s.append(dictation(&format!("entry {i}"), now - 1000 + i))
                .unwrap();
        }
        s.prune().unwrap();
        let kept = all(&s);
        assert_eq!(kept.len(), 200);
        cleanup(&path);

        let path = temp();
        let mut s = store(&path, Policy::default());
        for i in 0..250u64 {
            s.append(dictation(&format!("entry {i}"), now - 1000 + i))
                .unwrap();
        }
        s.append(dictation(&"word ".repeat(2_000_000), now))
            .unwrap();
        s.prune().unwrap();
        assert_eq!(all(&s).len(), 251);
        cleanup(&path);
    }

    #[test]
    fn legacy_lines_round_trip_without_fabricated_durations() {
        let path = temp();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            "{\"ts\":1700000000,\"text\":\"old words here\"}\nnot json\n",
        )
        .unwrap();
        let mut s = store(&path, Policy::default());
        s.append(dictation("new one", 1_700_000_100_000)).unwrap();
        let entries = all(&s);
        assert_eq!(entries.len(), 2);
        let old = &entries[0];
        assert!(old.legacy);
        assert_eq!(old.started_ms, 1_700_000_000_000);
        assert_eq!((old.ended_ms, old.audio_ms), (None, None));
        assert_eq!(old.words, 3);
        assert!(old.id.starts_with("legacy-1700000000-"));
        assert_eq!(
            parse_line(r#"{"ts":1700000000,"text":"old words here"}"#)
                .unwrap()
                .id,
            old.id
        );
        let new = &entries[1];
        assert!(!new.legacy);
        assert_eq!(new.audio_ms, Some(3000));
        // The raw legacy and unparsable lines are untouched on disk.
        let raw = fs::read_to_string(&path).unwrap();
        assert!(raw.starts_with("{\"ts\":1700000000,\"text\":\"old words here\"}\nnot json\n"));
        assert!(!raw.contains("\"legacy\""));
        cleanup(&path);
    }

    #[test]
    fn append_repairs_a_torn_final_line() {
        let path = temp();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{\"ts\":1,\"text\":\"ok\"}\n{\"id\":\"torn").unwrap();
        let mut s = store(&path, Policy::default());
        s.append(dictation("after crash", 5_000)).unwrap();
        let texts: Vec<_> = all(&s).into_iter().map(|e| e.text).collect();
        assert_eq!(texts, ["ok", "after crash"]);
        cleanup(&path);
    }

    #[test]
    fn explicit_count_age_and_disabled_storage() {
        let path = temp();
        let mut s = store(
            &path,
            Policy {
                max_entries: Some(2),
                max_age_days: 1,
                ..Default::default()
            },
        );
        let now = now_ms();
        for word in ["one", "two", "three"] {
            s.append(dictation(word, now)).unwrap();
        }
        assert_eq!(
            all(&s).into_iter().map(|e| e.text).collect::<Vec<_>>(),
            ["two", "three"]
        );
        // Entries older than max_age_days are hidden and pruned.
        s.policy.max_entries = None;
        s.append(dictation("ancient", now - 3 * 86_400_000))
            .unwrap();
        assert_eq!(all(&s).len(), 2);
        s.prune().unwrap();
        assert!(!fs::read_to_string(&path).unwrap().contains("ancient"));
        s.configure(Policy {
            enabled: false,
            ..Default::default()
        })
        .unwrap();
        s.append(dictation("secret", now)).unwrap();
        assert!(!path.exists());
        cleanup(&path);
    }

    #[test]
    fn query_pages_newest_first_with_filters() {
        let path = temp();
        let mut s = store(&path, Policy::default());
        for i in 0..10u64 {
            let mut e = dictation(
                &format!("Item {i} {}", if i % 2 == 0 { "even" } else { "odd" }),
                1_000 + i,
            );
            if i == 9 {
                e.kind = Kind::Meeting;
            }
            s.append(e).unwrap();
        }
        let page = s
            .query(&Query {
                limit: 3,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.total, 10);
        let texts: Vec<_> = page.entries.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["Item 9 odd", "Item 8 even", "Item 7 odd"]);
        let page = s
            .query(&Query {
                offset: 8,
                limit: 3,
                ..Default::default()
            })
            .unwrap();
        assert_eq!(page.entries.len(), 2);
        assert_eq!(page.entries[1].text, "Item 0 even");
        let page = s
            .query(&Query {
                text: Some(" EVEN ".into()),
                from_ms: Some(1_002),
                to_ms: Some(1_008),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            page.entries
                .iter()
                .map(|e| e.started_ms)
                .collect::<Vec<_>>(),
            [1_006, 1_004, 1_002]
        );
        let meetings = s
            .query(&Query {
                kind: Some(Kind::Meeting),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(meetings.total, 1);
        let past_end = s
            .query(&Query {
                offset: 50,
                ..Default::default()
            })
            .unwrap();
        assert!(past_end.entries.is_empty());
        assert_eq!(
            Query {
                limit: 100_000,
                ..Default::default()
            }
            .limit(),
            MAX_PAGE
        );
        cleanup(&path);
    }

    #[test]
    fn recent_reads_the_tail_across_chunk_boundaries() {
        let path = temp();
        let mut s = store(&path, Policy::default());
        let big = "x".repeat(70 * 1024);
        s.append(dictation("first", 1)).unwrap();
        s.append(dictation(&big, 2)).unwrap();
        for i in 0..5 {
            s.append(dictation(&format!("r{i}"), 3)).unwrap();
        }
        assert_eq!(s.recent(3).unwrap(), ["r4", "r3", "r2"]);
        let seven = s.recent(10).unwrap();
        assert_eq!(seven.len(), 7);
        assert_eq!(seven[5], big);
        assert_eq!(seven[6], "first");
        cleanup(&path);
    }

    #[test]
    fn exports_stream_every_entry() {
        let path = temp();
        let mut s = store(&path, Policy::default());
        s.append(dictation("hello there\nsecond line", 1_700_000_000_000))
            .unwrap();
        s.append(
            Entry::new(
                Kind::Meeting,
                1_700_000_100_000,
                1_700_000_160_000,
                60_000,
                "a b",
            )
            .with_segments(vec![Segment {
                start_ms: 1_000,
                end_ms: 2_000,
                text: "a b".into(),
            }])
            .with_app_bundle("com.example.app"),
        )
        .unwrap();
        let dir = path.parent().unwrap();
        let json = dir.join("out.json");
        s.export(ExportFormat::Json, 0, &json).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&json).unwrap()).unwrap();
        assert_eq!(value["entries"].as_array().unwrap().len(), 2);
        assert_eq!(value["entries"][1]["segments"][0]["start_ms"], 1_000);
        // An existing file is never overwritten.
        assert!(s.export(ExportFormat::Json, 0, &json).is_err());
        let md = dir.join("out.md");
        s.export(ExportFormat::Markdown, 0, &md).unwrap();
        let text = fs::read_to_string(&md).unwrap();
        assert!(text.contains("## 2023-11-14"));
        assert!(text.contains("> hello there\n> second line\n"));
        assert!(text.contains("- [22:15:01] a b"));
        assert!(text.contains("com.example.app"));
        cleanup(&path);
    }

    #[test]
    fn concurrent_appends_then_clear_are_ordered() {
        let path = temp();
        let tx = spawn(path.clone());
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let tx = tx.clone();
                std::thread::spawn(move || {
                    for j in 0..4 {
                        tx.send(Command::Append(dictation(&format!("{i}-{j}"), now_ms())))
                            .unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let (reply, rx) = mpsc::channel();
        tx.send(Command::Recent(200, reply)).unwrap();
        assert_eq!(rx.recv().unwrap().len(), 32);
        let (reply, rx) = mpsc::channel();
        tx.send(Command::Query(Query::default(), reply)).unwrap();
        let page = rx.recv().unwrap();
        assert_eq!(page.total, 32);
        let ids: std::collections::HashSet<_> = page.entries.iter().map(|e| &e.id).collect();
        assert_eq!(ids.len(), page.entries.len());
        let (reply, rx) = mpsc::channel();
        tx.send(Command::Clear(reply)).unwrap();
        rx.recv().unwrap();
        assert!(!path.exists());
        tx.send(Command::Append(dictation("after", now_ms())))
            .unwrap();
        let (reply, rx) = mpsc::channel();
        tx.send(Command::Recent(200, reply)).unwrap();
        assert_eq!(rx.recv().unwrap(), vec!["after"]);
        drop(tx);
        cleanup(&path);
    }

    #[test]
    fn write_failure_does_not_kill_owner() {
        let path = temp();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"block directory").unwrap();
        let tx = spawn(path.join("bad"));
        tx.send(Command::Append(dictation("secret", 1))).unwrap();
        let (reply, rx) = mpsc::channel();
        tx.send(Command::Recent(1, reply)).unwrap();
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap().is_empty());
        drop(tx);
        cleanup(&path);
    }
}
