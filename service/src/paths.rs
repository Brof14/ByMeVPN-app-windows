//! Filesystem locations owned by the privileged Windows service.
use std::path::PathBuf;

/// Root directory for ByMeVPN service state under ProgramData.
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("ByMeVPN")
}

/// Directory for the structured service log.
pub fn log_dir() -> PathBuf {
    data_dir().join("logs")
}
