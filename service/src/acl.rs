//! Access control for the service-owned directories.
//!
//! The service keeps its engine binaries, its configuration and its state in
//! `%ProgramData%\ByMeVPN`. A standard user must be able to read the log and
//! the state (the app shows them) but must not be able to replace a binary or
//! a configuration file, otherwise "the service starts the pinned engine"
//! would be a promise the file system does not keep.
//!
//! The ACL is applied with the built-in `icacls` tool: a fixed system binary,
//! a fixed argument list and a path the service owns. No user input reaches
//! the command line.

use std::path::Path;
use std::process::{Command, Stdio};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Restricts `directory` to SYSTEM and administrators, readable by users.
///
/// Inheritance is removed first so a permissive parent cannot widen the result,
/// then the three exact entries are granted. Best effort: a failure is logged
/// and the caller keeps its integrity checks, which do not depend on the ACL.
pub fn protect_system_directory(directory: &Path) -> Result<(), String> {
    let system_root = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let icacls = system_root.join("System32").join("icacls.exe");
    if !icacls.is_file() {
        return Err("Не удалось настроить права на папку службы.".to_string());
    }
    let path = directory.as_os_str();
    let status = Command::new(&icacls)
        .arg(path)
        .args(["/inheritance:r"])
        .args(["/grant:r", "*S-1-5-18:(OI)(CI)F"])
        .args(["/grant:r", "*S-1-5-32-544:(OI)(CI)F"])
        .args(["/grant:r", "*S-1-5-32-545:(OI)(CI)RX"])
        .arg("/T")
        .arg("/C")
        .arg("/Q")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|_| "Не удалось настроить права на папку службы.".to_string())?;
    if !status.success() {
        crate::audit::line(&format!(
            "icacls exit {:?} for service directory",
            status.code()
        ));
        return Err("Не удалось настроить права на папку службы.".to_string());
    }
    Ok(())
}

#[cfg(windows)]
use std::os::windows::process::CommandExt;
