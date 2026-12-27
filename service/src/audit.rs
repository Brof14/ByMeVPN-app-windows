//! Minimal audit log.
//!
//! Records command names, outcomes, filter counts and identity decisions. It
//! never records endpoint hostnames, tokens or user content, so the file can
//! be attached to a support request without leaking anything.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 512 * 1024;
static LOG: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Directory the service owns for logs and its policy file.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("ByMeVPN")
}

/// Points the log at the service data directory.
///
/// The audit trail and the structured log are two views of the same events;
/// both are initialised together so a command is never recorded in one and
/// missing from the other.
pub fn init() {
    let dir = data_dir();
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut slot) = LOG.lock() {
        *slot = Some(dir.join("service.log"));
    }
    crate::logging::init(crate::logging::log_dir());
    crate::logging::record("service", crate::logging::Level::Info, "log-opened", "");
}

/// Appends one line. Never fails the caller: logging must not break the
/// protective path.
pub fn line(text: &str) {
    let path = match LOG.lock() {
        Ok(slot) => slot.clone(),
        Err(_) => None,
    };
    let Some(path) = path else {
        return;
    };
    if let Ok(metadata) = fs::metadata(&path) {
        if metadata.len() > MAX_LOG_BYTES {
            let _ = fs::rename(&path, path.with_extension("log.1"));
        }
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{stamp} {text}");
    }
}
