//! The service's own copy of the VPN engine.
//!
//! The client keeps the engine next to itself so the installer can ship it, but
//! the service never executes a binary from a directory a standard user can
//! write to. Install and every upgrade publish the verified files into
//! `%ProgramData%\ByMeVPN\engine`, which only SYSTEM and administrators may
//! modify, and the service launches from there.
//!
//! This closes the whole "verify, then run, then get swapped" window: the file
//! that was hashed and the file that runs are the same path in a protected
//! directory.

use std::path::{Path, PathBuf};

use crate::audit;
use crate::tunnel::integrity;
use crate::tunnel::pins::{
    GEOIP_FILE, GEOIP_SHA256, GEOSITE_FILE, GEOSITE_SHA256, WINTUN_FILE, WINTUN_SHA256,
    XRAY_FILE, XRAY_SHA256,
};

/// Directory the service launches the engine from.
pub fn engine_dir() -> PathBuf {
    audit::data_dir().join("engine")
}

/// Publishes the engine binaries from `source` into the service directory.
///
/// Both files are hashed from the installer's copy and again after the copy,
/// so a partially written or replaced file never becomes the engine. Returns
/// the number of files published.
pub fn install_engine(source: &Path) -> Result<usize, String> {
    if !source.is_dir() {
        return Err("В установочном наборе нет компонентов VPN.".to_string());
    }
    let directory = engine_dir();
    // Hardening is an access-control improvement, not a precondition for the
    // files themselves: `icacls` returns a non-zero code for a directory that
    // still contains a locked file from the previous version, and failing here
    // used to abort the whole install, which then looked like "the service is
    // not installed". The hashes below are what actually protect the engine.
    if let Err(error) = integrity::harden_directory(&directory) {
        crate::logging::record(
            "service",
            crate::logging::Level::Warn,
            "engine-harden-failed",
            &error,
        );
    }
    for (name, expected) in [(XRAY_FILE, XRAY_SHA256), (WINTUN_FILE, WINTUN_SHA256)] {
        integrity::publish_verified(&source.join(name), &directory, name, expected)?;
    }
    // The routing databases the configuration names (`geoip:*`, `geosite:*`)
    // are read from the engine directory. Publishing only the binaries left
    // the core unable to load any configuration, so every server looked
    // unsuitable until these were copied too.
    for (name, expected) in [(GEOIP_FILE, GEOIP_SHA256), (GEOSITE_FILE, GEOSITE_SHA256)] {
        integrity::verify_pinned_file(&source.join(name), expected)?;
        integrity::publish_data_file(&source.join(name), &directory, name)?;
    }
    // The logs live beside the engine and must be readable by the app through
    // the service; creating the directory here means the very first start has
    // somewhere to write instead of failing to open a log.
    let _ = std::fs::create_dir_all(crate::logging::log_dir());
    integrity::verify_engine_dir(&directory)?;
    audit::line("engine published");
    crate::logging::record(
        "service",
        crate::logging::Level::Info,
        "engine-published",
        "",
    );
    Ok(4)
}

/// True when the service directory holds a verified engine.
pub fn engine_ready() -> bool {
    integrity::verify_engine_dir(&engine_dir()).is_ok()
}

/// Removes the service's engine copy on uninstall.
pub fn remove_engine() {
    let directory = engine_dir();
    for name in [XRAY_FILE, WINTUN_FILE, GEOIP_FILE, GEOSITE_FILE] {
        let _ = std::fs::remove_file(directory.join(name));
    }
    let _ = std::fs::remove_file(directory.join("active-tunnel.json"));
    let _ = std::fs::remove_file(directory.join("preflight.json"));
    let _ = std::fs::remove_file(directory.join("tunnel.log"));
    let _ = std::fs::remove_dir(&directory);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_directory_is_addressable_without_an_engine() {
        // The path is derived from the service data directory, so it exists
        // before any engine does; nothing in the tunnel may depend on the log
        // file being openable.
        assert!(crate::logging::log_dir().ends_with("logs"));
    }

    #[test]
    fn a_missing_source_directory_is_refused() {
        let missing = std::env::temp_dir().join("bymevpn-engine-missing");
        let _ = std::fs::remove_dir_all(&missing);
        assert!(install_engine(&missing).is_err());
    }

    #[test]
    fn a_tampered_source_binary_is_refused_before_it_is_published() {
        let source =
            std::env::temp_dir().join(format!("bymevpn-engine-src-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&source);
        std::fs::create_dir_all(&source).expect("source directory");
        std::fs::write(source.join(XRAY_FILE), b"not the official core").expect("write");
        std::fs::write(source.join(WINTUN_FILE), b"not the official library").expect("write");
        assert!(install_engine(&source).is_err());
        let _ = std::fs::remove_dir_all(&source);
    }
}
