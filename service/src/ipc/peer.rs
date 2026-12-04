//! Caller authentication for the service pipe.
//!
//! Three independent requirements must hold before a command is accepted:
//!
//! 1. the pipe DACL let the caller open it (SYSTEM or an interactive user);
//! 2. the caller's token is a real user or SYSTEM, never anonymous/nobody;
//! 3. the caller's executable is the installed ByMeVPN client: same full image
//!    path **and** the same SHA-256 the installer recorded.
//!
//! The third check is what keeps a random process of the same user from
//! driving the privileged service. The path alone is not enough once the
//! client runs without administrator rights: a user who can rewrite their own
//! `ByMeVPN.exe` would otherwise be able to inherit the service's identity, so
//! the content the installer measured is checked too.

use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId;
use windows_sys::Win32::System::Threading::{
    OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};

const SYSTEM_SID: &str = "S-1-5-18";
const ANONYMOUS_SID: &str = "S-1-5-7";
const NOBODY_SID: &str = "S-1-0-0";

/// An authenticated client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub pid: u32,
    pub user_sid: String,
    pub image: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthError {
    /// The pipe call failed before identity was known.
    Pipe(u32),
    /// The caller's process could not be queried.
    Process(u32),
    /// The caller is the anonymous or nobody principal.
    Anonymous,
    /// The caller is not the installed client.
    NotTheClient,
    /// The caller is at the recorded path but its content changed.
    ChangedClient,
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::Pipe(code) => write!(f, "pipe identity failed ({code})"),
            AuthError::Process(code) => write!(f, "process identity failed ({code})"),
            AuthError::Anonymous => write!(f, "anonymous caller rejected"),
            AuthError::NotTheClient => write!(f, "caller is not the installed client"),
            AuthError::ChangedClient => write!(f, "client image does not match the recorded hash"),
        }
    }
}

/// Checks the peer of `pipe` against the installed client path and hash.
pub fn authenticate(
    pipe: HANDLE,
    allowed_image: &Path,
    recorded_hash: &str,
) -> Result<Peer, AuthError> {
    let mut pid: u32 = 0;
    if unsafe { GetNamedPipeClientProcessId(pipe, &mut pid) } == 0 || pid == 0 {
        return Err(AuthError::Pipe(unsafe {
            windows_sys::Win32::Foundation::GetLastError()
        }));
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(AuthError::Process(unsafe {
            windows_sys::Win32::Foundation::GetLastError()
        }));
    }
    let image = match image_path(process) {
        Ok(image) => image,
        Err(error) => {
            unsafe { CloseHandle(process) };
            return Err(error);
        }
    };
    let sid = match process_user_sid(process) {
        Ok(sid) => sid,
        Err(error) => {
            unsafe { CloseHandle(process) };
            return Err(error);
        }
    };
    unsafe { CloseHandle(process) };

    if sid == ANONYMOUS_SID || sid == NOBODY_SID {
        return Err(AuthError::Anonymous);
    }
    if sid != SYSTEM_SID {
        if !crate::pathmatch::same_path(&image, &allowed_image.to_string_lossy()) {
            return Err(AuthError::NotTheClient);
        }
        let path = Path::new(&image);
        if crate::tunnel::integrity::verify_client_image(path, recorded_hash).is_err() {
            return Err(AuthError::ChangedClient);
        }
    }
    Ok(Peer {
        pid,
        user_sid: sid,
        image,
    })
}

fn image_path(process: HANDLE) -> Result<String, AuthError> {
    let mut buffer = [0u16; 1024];
    let mut size = buffer.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size) };
    if ok == 0 {
        return Err(AuthError::Process(unsafe {
            windows_sys::Win32::Foundation::GetLastError()
        }));
    }
    Ok(String::from_utf16_lossy(&buffer[..size as usize]))
}

fn process_user_sid(process: HANDLE) -> Result<String, AuthError> {
    let mut token: HANDLE = std::ptr::null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(AuthError::Process(unsafe {
            windows_sys::Win32::Foundation::GetLastError()
        }));
    }
    let mut needed: u32 = 0;
    unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed) };
    if needed == 0 {
        unsafe { CloseHandle(token) };
        return Err(AuthError::Process(0));
    }
    let mut buffer = vec![0u8; needed as usize];
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr() as *mut core::ffi::c_void,
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        unsafe { CloseHandle(token) };
        return Err(AuthError::Process(unsafe {
            windows_sys::Win32::Foundation::GetLastError()
        }));
    }
    let token_user = buffer.as_ptr() as *const TOKEN_USER;
    let sid = unsafe { (*token_user).User.Sid };
    let mut text: *mut u16 = std::ptr::null_mut();
    let converted = unsafe { ConvertSidToStringSidW(sid, &mut text) };
    if converted == 0 || text.is_null() {
        unsafe { CloseHandle(token) };
        return Err(AuthError::Process(unsafe {
            windows_sys::Win32::Foundation::GetLastError()
        }));
    }
    let value = unsafe { pwstr_to_string(text) };
    unsafe {
        LocalFree(text as *mut core::ffi::c_void);
        CloseHandle(token);
    }
    Ok(value)
}

unsafe fn pwstr_to_string(pointer: *const u16) -> String {
    let mut len = 0usize;
    while *pointer.add(len) != 0 && len < 1024 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(pointer, len))
}

/// True when `path` is the installed client.
pub fn same_path(left: &str, right: &Path) -> bool {
    crate::pathmatch::same_path(left, &right.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_installed_client_image_matches() {
        let installed = Path::new(r"C:\Program Files\ByMeVPN\ByMeVPN.exe");
        assert!(same_path(
            r"c:\program files\bymevpn\BYMEVPN.EXE",
            installed
        ));
        assert!(same_path(
            r"C:/Program Files/ByMeVPN/ByMeVPN.exe",
            installed
        ));
        assert!(!same_path(r"C:\Users\Public\ByMeVPN.exe", installed));
        assert!(!same_path(r"C:\Program Files\ByMeVPN\other.exe", installed));
    }
}
