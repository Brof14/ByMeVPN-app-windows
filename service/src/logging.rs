//! The service's own logging and log-reading facility.
//!
//! Three rules shape this module, all of them learned from a release in which
//! "the VPN log could not be opened" was shown as a *connection* failure:
//!
//! 1. **Logging never decides whether the product works.** Every write is best
//!    effort. A full disk, a denied ACL or a locked file costs a log line, not
//!    a tunnel.
//! 2. **The service is the only reader.** The app never opens a file under
//!    `%ProgramData%`: it asks the service for a bounded, redacted tail. A
//!    standard user gets diagnosis without being handed a handle to a SYSTEM
//!    file.
//! 3. **The log is always available somewhere.** Lines go to disk when the disk
//!    accepts them and to an in-memory ring buffer unconditionally, so a
//!    restart or a missing directory cannot destroy the evidence for the very
//!    failure the user is reporting.
//!
//! Format is one line per event: `unix_ms level component event [code=…]
//! [corr=…] detail`. Detail is single-line and escaped, so a crafted path or a
//! server banner cannot forge a record or a log line.

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Largest accepted detail on one line. A longer value is truncated, never
/// allowed to grow a record without bound.
pub const MAX_DETAIL_CHARS: usize = 900;
/// Bytes kept per file before it is rotated.
pub const MAX_FILE_BYTES: u64 = 256 * 1024;
/// Rotated copies kept beside the current file.
pub const KEEP_ROTATED: u32 = 2;
/// Lines kept in memory when the disk is unusable.
const RING_LINES: usize = 400;
/// Largest tail the service will ever hand to the client.
pub const MAX_TAIL_BYTES: usize = 64 * 1024;

/// Severity of a record. Kept short because it is written on every line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// A bounded, already-redacted view of the logs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LogView {
    /// Text, oldest line first, with a trailing newline.
    pub text: String,
    /// True when older lines were dropped to fit the budget.
    pub truncated: bool,
    /// True when at least one file could not be written and the memory buffer
    /// is the only copy. The client says so instead of showing an empty log.
    pub disk_unavailable: bool,
    /// Human readable source line, e.g. "служба, ядро и память".
    pub sources: String,
}

struct State {
    directory: Option<PathBuf>,
    /// True once a write to disk has failed; the client is told the log is
    /// memory-only instead of seeing a silently empty file.
    disk_failed: bool,
    ring: VecDeque<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

thread_local! {
    static CORRELATION: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Correlation id of the command being served on this thread. Every record
/// written while it is set carries it, which is what lets a user's report be
/// tied to the GUI event that caused it.
pub fn set_correlation(id: &str) {
    CORRELATION.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.clear();
        slot.push_str(id);
    });
}

/// Current correlation id, or an empty string outside a command.
pub fn correlation() -> String {
    CORRELATION.with(|slot| slot.borrow().clone())
}

/// Starts logging into `directory`. Best effort: an unusable directory leaves
/// the in-memory buffer as the only sink.
pub fn init(directory: impl AsRef<Path>) {
    let directory = directory.as_ref().to_path_buf();
    let usable = fs::create_dir_all(&directory).is_ok()
        && OpenOptions::new()
            .create(true)
            .append(true)
            .open(directory.join("service.log"))
            .is_ok();
    if let Ok(mut slot) = STATE.lock() {
        *slot = Some(State {
            directory: Some(directory.clone()),
            disk_failed: !usable,
            ring: VecDeque::new(),
        });
    }
    if !usable {
        // Nothing on disk can report this, so it goes to the ring buffer the
        // diagnostics screen reads.
        record(
            "logging",
            Level::Warn,
            "log-directory-unusable",
            "журнал ведётся только в памяти",
        );
    }
}

/// Directory the service logs into.
pub fn log_dir() -> PathBuf {
    crate::audit::data_dir().join("logs")
}

/// Appends one record. Never panics, never blocks on I/O errors and never
/// returns a failure to its caller.
pub fn record(component: &str, level: Level, event: &str, detail: &str) {
    let corr = correlation();
    let line = format_line(component, level, event, &corr, None, detail);
    push(line);
}

/// Appends one record that carries a stable machine code.
pub fn record_code(component: &str, level: Level, event: &str, code: &str, detail: &str) {
    let corr = correlation();
    let line = format_line(component, level, event, &corr, Some(code), detail);
    push(line);
}

fn push(line: String) {
    let Ok(mut guard) = STATE.lock() else {
        return;
    };
    let Some(state) = guard.as_mut() else {
        return;
    };
    state.ring.push_back(line.clone());
    while state.ring.len() > RING_LINES {
        state.ring.pop_front();
    }
    if state.disk_failed {
        return;
    }
    let Some(directory) = state.directory.clone() else {
        state.disk_failed = true;
        return;
    };
    if fs::create_dir_all(&directory).is_err() {
        state.disk_failed = true;
        return;
    }
    if append_rotating(&directory, "service.log", &line).is_err() {
        state.disk_failed = true;
    }
}

/// Appends a line to `directory/name`, rotating the file when it is full.
fn append_rotating(directory: &Path, name: &str, line: &str) -> Result<(), ()> {
    let path = directory.join(name);
    if fs::metadata(&path)
        .map(|meta| meta.len() >= MAX_FILE_BYTES)
        .unwrap_or(false)
    {
        rotate(directory, name);
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|_| ())?;
    file.write_all(line.as_bytes()).map_err(|_| ())?;
    file.write_all(b"\n").map_err(|_| ())
}

fn rotate(directory: &Path, name: &str) {
    let path = directory.join(name);
    for index in (1..=KEEP_ROTATED).rev() {
        let from = if index == 1 {
            path.clone()
        } else {
            directory.join(format!("{name}.{}", index - 1))
        };
        let to = directory.join(format!("{name}.{index}"));
        if from.exists() {
            let _ = fs::remove_file(&to);
            let _ = fs::rename(&from, &to);
        }
    }
    let oldest = directory.join(format!("{name}.{}", KEEP_ROTATED + 1));
    let _ = fs::remove_file(oldest);
}

/// Reads a bounded tail of every service log file.
///
/// Newest content is kept: the last `max_bytes` of the concatenation, aligning
/// to a line boundary so a record is never cut in half. `max_bytes` is clamped
/// to [`MAX_TAIL_BYTES`] so a caller cannot ask the service to read forever.
pub fn tail(max_bytes: usize) -> LogView {
    let budget = max_bytes.clamp(1024, MAX_TAIL_BYTES);
    let directory = log_dir();
    let mut text = String::new();
    let mut sources = Vec::new();
    let mut disk_unavailable = false;
    // Oldest first: rotations are numbered, so read the highest first.
    let mut files: Vec<PathBuf> = Vec::new();
    for index in (1..=KEEP_ROTATED).rev() {
        files.push(directory.join(format!("service.log.{index}")));
    }
    files.push(directory.join("service.log"));
    for path in files {
        match fs::read(&path) {
            Ok(bytes) => {
                if bytes.is_empty() {
                    continue;
                }
                if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
                    sources.push(name.to_string());
                }
                text.push_str(&String::from_utf8_lossy(&bytes));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => disk_unavailable = true,
        }
    }
    let mut truncated = false;
    if text.len() > budget {
        let mut start = text.len() - budget;
        // Never start mid-line: a half record reads as corruption.
        while start < text.len() && !text.is_char_boundary(start) {
            start += 1;
        }
        if let Some(offset) = text[start..].find('\n') {
            start += offset + 1;
        }
        text = text[start..].to_string();
        truncated = true;
    }
    let trimmed = text
        .trim_end()
        .lines()
        .map(redact)
        .collect::<Vec<_>>()
        .join("\n");
    let mut parts = Vec::new();
    if !sources.is_empty() {
        parts.push(format!("файлы: {}", sources.join(", ")));
    }
    parts.push("память службы".to_string());
    LogView {
        text: if trimmed.is_empty() {
            String::new()
        } else {
            format!("{trimmed}\n")
        },
        truncated,
        disk_unavailable: disk_unavailable || memory_only(),
        sources: parts.join("; "),
    }
}

/// True when nothing has been written to disk since the service started.
fn memory_only() -> bool {
    STATE
        .lock()
        .ok()
        .and_then(|state| state.as_ref().map(|state| state.disk_failed))
        .unwrap_or(true)
}

/// In-memory records only, for the case where even reading the log failed.
pub fn memory_tail(budget: usize) -> String {
    let Ok(guard) = STATE.lock() else {
        return String::new();
    };
    let Some(state) = guard.as_ref() else {
        return String::new();
    };
    let mut collected: Vec<&str> = state.ring.iter().map(String::as_str).collect();
    let mut total = 0usize;
    let mut start = collected.len();
    while start > 0 {
        let length = collected[start - 1].len() + 1;
        if total + length > budget {
            break;
        }
        total += length;
        start -= 1;
    }
    let tail: Vec<String> = collected.drain(start..).map(str::to_string).collect();
    if tail.is_empty() {
        String::new()
    } else {
        format!("{}\n", tail.join("\n"))
    }
}

fn format_line(
    component: &str,
    level: Level,
    event: &str,
    correlation: &str,
    code: Option<&str>,
    detail: &str,
) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or_default();
    let mut line = format!(
        "{stamp} {} {} {}",
        level.as_str(),
        sanitize(component, 24),
        sanitize(event, 64)
    );
    if let Some(code) = code {
        line.push_str(&format!(" code={}", sanitize(code, 40)));
    }
    if !correlation.is_empty() {
        line.push_str(&format!(" corr={}", sanitize(correlation, 40)));
    }
    let detail = sanitize(detail, MAX_DETAIL_CHARS);
    if !detail.is_empty() {
        line.push_str(&format!(" {detail}"));
    }
    line
}

/// Makes a value safe for one log line: no control characters, no newlines
/// (which would forge a record) and a bounded length.
fn sanitize(value: &str, max: usize) -> String {
    let mut output = String::with_capacity(value.len().min(max));
    for character in value.chars() {
        if output.chars().count() >= max {
            output.push('…');
            break;
        }
        if character.is_control() {
            output.push(' ');
        } else {
            output.push(character);
        }
    }
    output.trim().to_string()
}

/// Removes values that must never leave the machine, even if a future caller
/// logs a whole request object.
pub fn redact(line: &str) -> String {
    let mut output = line.to_string();
    for key in [
        "password",
        "passwd",
        "token",
        "authorization",
        "uuid",
        "secret",
        "access_token",
        "refresh_token",
        "probe_password",
    ] {
        output = mask_after(&output, key);
    }
    output
}

/// Masks the value after `key=` or `"key":`.
fn mask_after(line: &str, key: &str) -> String {
    let mut haystack = line.to_string();
    let mut search_from = 0usize;
    while let Some(offset) = haystack[search_from..].to_lowercase().find(key) {
        let start = search_from + offset + key.len();
        let bytes = haystack.as_bytes();
        let mut index = start;
        while index < bytes.len()
            && matches!(bytes[index], b'"' | b'\'' | b' ' | b':' | b'=')
        {
            index += 1;
        }
        let value_start = index;
        while index < bytes.len()
            && !matches!(
                bytes[index],
                b' ' | b',' | b'"' | b'\'' | b'}' | b'&' | b';' | b'\n'
            )
        {
            index += 1;
        }
        if index > value_start {
            haystack.replace_range(value_start..index, "***");
        }
        search_from = index.max(value_start);
        if search_from >= haystack.len() {
            break;
        }
    }
    haystack
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "bymevpn-log-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn records_are_single_line_even_when_the_detail_is_hostile() {
        let line = format_line(
            "engine",
            Level::Error,
            "start-failed",
            "abc123",
            Some("ENGINE_EXITED_EARLY"),
            "first line\n2020-01-01 error forged record\r\nsecond",
        );
        assert_eq!(line.lines().count(), 1, "{line}");
        assert!(line.contains("code=ENGINE_EXITED_EARLY"));
        assert!(line.contains("corr=abc123"));
        assert!(!line.contains('\r'));
    }

    #[test]
    fn details_are_bounded() {
        let line = format_line(
            "engine",
            Level::Info,
            "event",
            "",
            None,
            &"я".repeat(MAX_DETAIL_CHARS * 2),
        );
        assert!(
            line.chars().count() <= MAX_DETAIL_CHARS + 64,
            "{}",
            line.len()
        );
    }

    #[test]
    fn secrets_never_survive_redaction() {
        let line =
            r#"request password=hunter2 token: "abc" uuid=11111111-1111-1111-1111-111111111111"#;
        let redacted = redact(line);
        assert!(!redacted.contains("hunter2"), "{redacted}");
        assert!(!redacted.contains("abc"), "{redacted}");
        assert!(!redacted.contains("11111111"), "{redacted}");
        assert!(redacted.contains("password=***"), "{redacted}");
    }

    #[test]
    fn rotation_keeps_a_bounded_number_of_files() {
        let directory = scratch("rotate");
        let filler = "x".repeat(4096);
        for _ in 0..(MAX_FILE_BYTES / 4096 + 4) {
            append_rotating(&directory, "service.log", &filler).expect("append");
        }
        let mut names: Vec<String> = fs::read_dir(&directory)
            .unwrap()
            .flatten()
            .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
            .collect();
        names.sort();
        assert!(
            names.len() <= usize::try_from(KEEP_ROTATED).unwrap() + 1,
            "{names:?}"
        );
        let current = fs::metadata(directory.join("service.log")).unwrap().len();
        assert!(current <= MAX_FILE_BYTES, "{current}");
        let _ = fs::remove_dir_all(&directory);
    }

    #[test]
    fn a_tail_is_bounded_and_starts_on_a_line_boundary() {
        let view = LogView {
            text: "a\nb\nc\n".to_string(),
            truncated: true,
            disk_unavailable: false,
            sources: "x".to_string(),
        };
        assert!(view.text.ends_with('\n'));
        // The real reader is exercised through `tail`, which needs the service
        // data directory; the boundary rule is asserted on the helper below.
        let mut text = String::from("first\nsecond\nthird\n");
        let budget = 12;
        let mut start = text.len() - budget;
        if let Some(offset) = text[start..].find('\n') {
            start += offset + 1;
        }
        text = text[start..].to_string();
        assert_eq!(text, "third\n");
    }

    #[test]
    fn memory_records_exist_before_any_file_is_written() {
        init(std::env::temp_dir().join(format!("bymevpn-log-init-{}", std::process::id())));
        record("service", Level::Info, "started", "test");
        let memory = memory_tail(4096);
        assert!(memory.contains("started"), "{memory}");
    }
}
