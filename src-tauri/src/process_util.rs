//! Small, explicit Windows process facts the updater needs.
//!
//! The update helper has to know three things the standard library does not
//! answer: whether another process is still alive, how to start a program
//! without a console window, and how to ask Windows for an elevated copy of
//! itself. Each answer is a single focused function; nothing here is a general
//! process or shell facility.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// The installed version from Windows' own uninstall record, which the
/// installer writes as the last step of the install.
#[cfg(windows)]
pub fn installed_version(product_name: &str) -> Option<String> {
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;

    let path = format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{product_name}");
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        let Ok(key) = RegKey::predef(root).open_subkey_with_flags(&path, KEY_READ) else {
            continue;
        };
        let Ok(version) = key.get_value::<String, _>("DisplayVersion") else {
            continue;
        };
        let version = version.trim().to_string();
        if !version.is_empty() {
            return Some(version);
        }
    }
    None
}

#[cfg(not(windows))]
pub fn installed_version(_product_name: &str) -> Option<String> {
    None
}

/// Whether `pid` still names a running process.
#[cfg(windows)]
pub fn is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
pub fn is_alive(pid: u32) -> bool {
    pid != 0 && Path::new(&format!("/proc/{pid}")).exists()
}

/// Waits until `pid` exits, or the timeout passes. Returns whether it exited.
#[cfg(windows)]
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
    /// `SYNCHRONIZE` process access right (winnt.h). Only the wait needs it.
    const SYNCHRONIZE: u32 = 0x0010_0000;
    if pid == 0 {
        return true;
    }
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            // Already gone, or not ours to watch: either way it is not holding
            // the application's files open for us.
            return true;
        }
        let waited = WaitForSingleObject(
            handle,
            u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX),
        );
        CloseHandle(handle);
        waited == WAIT_OBJECT_0
    }
}

#[cfg(not(windows))]
pub fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if !is_alive(pid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    !is_alive(pid)
}

/// Keeps a background helper from opening a console window of its own.
pub fn detach(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

/// Runs a program through the standard Windows elevation prompt and waits for
/// it. Returns its exit code, or `None` when the user dismissed the prompt or
/// the program could not start.
///
/// Only the updater's own rollback uses this: replacing files in a protected
/// install directory is exactly what UAC exists for.
#[cfg(windows)]
pub fn run_elevated(program: &Path, arguments: &str) -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, WaitForSingleObject, INFINITE,
    };
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
    let verb = wide("runas");
    let file = wide(&program.to_string_lossy());
    let parameters = wide(arguments);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = parameters.as_ptr();
    info.nShow = SW_SHOWNORMAL;
    unsafe {
        if ShellExecuteExW(&mut info) == 0 || info.hProcess.is_null() {
            return None;
        }
        let waited = WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        if waited == WAIT_OBJECT_0 {
            let _ = GetExitCodeProcess(info.hProcess, &mut code);
        }
        CloseHandle(info.hProcess);
        Some(code)
    }
}

#[cfg(not(windows))]
pub fn run_elevated(_program: &Path, _arguments: &str) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_running_process_is_alive_and_pid_zero_is_not() {
        assert!(is_alive(std::process::id()));
        assert!(!is_alive(0));
    }

    #[test]
    fn waiting_for_a_finished_process_returns_immediately() {
        let mut child = Command::new(if cfg!(windows) { "cmd" } else { "true" })
            .args(if cfg!(windows) {
                vec!["/C", "exit 0"]
            } else {
                Vec::new()
            })
            .spawn()
            .expect("spawn");
        let _ = child.wait();
        assert!(wait_for_exit(child.id(), Duration::from_millis(500)));
    }
}
