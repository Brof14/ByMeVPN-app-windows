//! What the service really is, as opposed to whether one pipe call worked.
//!
//! The previous release mapped *every* transport failure to one sentence:
//! "the VPN service is not installed or not running, reinstall the app". A
//! service that was still starting, one that had failed to build its runtime,
//! one from a different version and one that had never been registered all
//! looked identical, and all of them pushed the user towards reinstalling.
//!
//! This module answers the question properly:
//!
//! * is the service registered (`OpenService`)?
//! * what state does the Service Control Manager report?
//! * does it answer on the pipe, and with which protocol version?
//! * does its version file match the running application?
//! * are the published engine binaries present?
//!
//! Only then does the app choose a sentence, and only a genuinely missing
//! service suggests reinstalling.

use serde::Serialize;

/// The service's installation and runtime state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No service registration at all.
    NotInstalled,
    /// Registered, stopped.
    Stopped,
    /// Registered, in the middle of starting.
    Starting,
    /// Registered, in the middle of stopping.
    Stopping,
    /// Registered and running.
    Running,
    /// Registered and running, but its privileged runtime failed.
    RuntimeUnavailable,
    /// Registered and running, but it does not answer on the pipe.
    Unresponsive,
    /// Runs a different protocol version than this application.
    VersionMismatch,
    /// The published engine binaries are missing or do not match.
    EngineNotReady,
    /// Something the app cannot classify; the message is still specific.
    Unknown,
}

impl State {
    pub fn is_usable(self) -> bool {
        matches!(self, State::Running)
    }
}

/// Everything the app knows about the service right now.
#[derive(Debug, Clone, Serialize)]
pub struct Health {
    pub state: State,
    pub installed: bool,
    pub running: bool,
    pub service_version: Option<String>,
    pub protocol: Option<u32>,
    pub engine_ready: bool,
    /// Sentence for the user.
    pub message: String,
    /// Safe next step.
    pub hint: String,
    /// Stable code, matching the service's error codes.
    pub code: &'static str,
    /// True when retrying in a second could succeed on its own.
    pub retryable: bool,
}

/// One sentence a window can show: what the service is, then the next step.
///
/// Every caller that has a measurement uses this, so the connection error, the
/// diagnostics screen and the updater never describe the same service state in
/// two different ways.
pub fn describe(health: &Health) -> String {
    match (
        health.message.trim().is_empty(),
        health.hint.trim().is_empty(),
    ) {
        (true, _) => String::new(),
        (false, true) => health.message.clone(),
        (false, false) => format!("{} {}", health.message, health.hint),
    }
}

impl Health {
    fn new(state: State, code: &'static str) -> Self {
        Self {
            state,
            installed: !matches!(state, State::NotInstalled),
            running: matches!(
                state,
                State::Running | State::Unresponsive | State::RuntimeUnavailable
            ),
            service_version: None,
            protocol: None,
            engine_ready: false,
            message: String::new(),
            hint: String::new(),
            code,
            retryable: matches!(
                state,
                State::Starting | State::Unresponsive | State::Stopped
            ),
        }
    }
}

/// Version stamp the service writes when it starts.
#[cfg(windows)]
pub fn version_stamp_path() -> std::path::PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\ProgramData"));
    base.join("ByMeVPN").join("service-version.json")
}

/// Version stamp the service wrote, if any.
fn read_stamp() -> Option<(String, u32)> {
    let bytes = std::fs::read(version_stamp_path()).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let version = value.get("version")?.as_str()?.to_string();
    let protocol = value.get("protocol")?.as_u64()? as u32;
    Some((version, protocol))
}

#[cfg(windows)]
mod platform {
    use super::{read_stamp, Health, State};
    use bymevpn_service::errors::Code;
    use bymevpn_service::protocol::PROTOCOL_VERSION;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_SERVICE_ALREADY_RUNNING};
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, StartServiceW,
        SC_MANAGER_CONNECT, SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
        SERVICE_START, SERVICE_START_PENDING, SERVICE_STATUS_PROCESS, SERVICE_STOPPED,
        SERVICE_STOP_PENDING,
    };

    /// `SERVICE_NAME` of the installed service.
    const SERVICE_NAME: &str = bymevpn_service::SERVICE_NAME;

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Service Control Manager state: `None` when not registered.
    fn scm_state() -> Result<Option<u32>, u32> {
        unsafe {
            let manager = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
            if manager.is_null() {
                return Err(GetLastError());
            }
            let handle = OpenServiceW(
                manager,
                wide(SERVICE_NAME).as_ptr(),
                SERVICE_QUERY_STATUS | SERVICE_START,
            );
            if handle.is_null() {
                let error = GetLastError();
                CloseServiceHandle(manager);
                // 1060 = ERROR_SERVICE_DOES_NOT_EXIST
                return if error == 1060 { Ok(None) } else { Err(error) };
            }
            let mut status: SERVICE_STATUS_PROCESS = std::mem::zeroed();
            let mut needed = 0u32;
            let ok = QueryServiceStatusEx(
                handle,
                SC_STATUS_PROCESS_INFO,
                &mut status as *mut _ as *mut u8,
                std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
                &mut needed,
            );
            let error = GetLastError();
            CloseServiceHandle(handle);
            CloseServiceHandle(manager);
            if ok == 0 {
                return Err(error);
            }
            Ok(Some(status.dwCurrentState))
        }
    }

    /// Asks the Service Control Manager to start the service.
    ///
    /// The installer grants interactive users `SERVICE_START` on this service
    /// only, so an unelevated app can recover its own protection after a reboot
    /// or an upgrade. No other right is granted, and no elevation prompt is
    /// shown.
    pub fn start_service() -> Result<(), u32> {
        unsafe {
            let manager = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
            if manager.is_null() {
                return Err(GetLastError());
            }
            let handle = OpenServiceW(manager, wide(SERVICE_NAME).as_ptr(), SERVICE_START);
            if handle.is_null() {
                let error = GetLastError();
                CloseServiceHandle(manager);
                return Err(error);
            }
            let started = StartServiceW(handle, 0, std::ptr::null());
            let error = GetLastError();
            CloseServiceHandle(handle);
            CloseServiceHandle(manager);
            if started == 0 && error != ERROR_SERVICE_ALREADY_RUNNING {
                return Err(error);
            }
            Ok(())
        }
    }

    /// One measurement of the service.
    ///
    /// Reads the Service Control Manager first, because it answers even when
    /// the service cannot: a stopped service has no pipe, and a pipe probe
    /// alone cannot tell "stopped" from "not installed".
    pub fn probe() -> Health {
        let scm = scm_state();
        let state = match scm {
            Ok(Some(SERVICE_RUNNING)) => None,
            Ok(Some(SERVICE_START_PENDING)) => {
                Some(Health::new(State::Starting, Code::ServiceStarting.as_str()))
            }
            Ok(Some(SERVICE_STOP_PENDING)) => Some(Health::new(
                State::Stopping,
                Code::ServiceInstalledStopped.as_str(),
            )),
            Ok(Some(SERVICE_STOPPED)) => Some(Health::new(
                State::Stopped,
                Code::ServiceInstalledStopped.as_str(),
            )),
            Ok(None) => Some(Health::new(
                State::NotInstalled,
                Code::ServiceNotInstalled.as_str(),
            )),
            Err(_) => Some(Health::new(
                State::Unknown,
                Code::ServiceUnresponsive.as_str(),
            )),
            Ok(Some(_)) => Some(Health::new(
                State::Unknown,
                Code::ServiceUnresponsive.as_str(),
            )),
        };
        if let Some(mut health) = state {
            fill_text(&mut health);
            return health;
        }
        // Running: the pipe decides whether it is useful.
        let stamp = read_stamp();
        let mut health = Health::new(State::Running, Code::ServiceUnresponsive.as_str());
        health.installed = true;
        health.running = true;
        if let Some((version, protocol)) = stamp.clone() {
            health.service_version = Some(version);
            health.protocol = Some(protocol);
        }
        match crate::vpn_engine::status_blocking() {
            Ok(status) => {
                health.state = if status.engine_ready {
                    State::Running
                } else {
                    State::EngineNotReady
                };
                health.service_version = Some(status.service_version);
                health.protocol = Some(status.protocol);
                health.engine_ready = status.engine_ready;
                health.code = if status.engine_ready {
                    Code::ServiceStarting.as_str()
                } else {
                    Code::EngineMissing.as_str()
                };
            }
            Err(problem) => {
                health.state = match problem.code.as_str() {
                    "SERVICE_RUNTIME_UNAVAILABLE" => State::RuntimeUnavailable,
                    "IPC_PROTOCOL_MISMATCH" => State::VersionMismatch,
                    _ => State::Unresponsive,
                };
                health.code = match problem.code.as_str() {
                    "SERVICE_RUNTIME_UNAVAILABLE" => Code::ServiceRuntimeUnavailable.as_str(),
                    "IPC_PROTOCOL_MISMATCH" => Code::IpcProtocolMismatch.as_str(),
                    "IPC_UNAVAILABLE" => Code::ServiceUnresponsive.as_str(),
                    "IPC_TIMEOUT" => Code::ServiceUnresponsive.as_str(),
                    _ => Code::ServiceUnresponsive.as_str(),
                };
                // A stamp that reports another protocol version is a definite
                // mismatch even when the pipe refuses to speak at all.
                if let Some((_, protocol)) = stamp {
                    if protocol != PROTOCOL_VERSION {
                        health.state = State::VersionMismatch;
                        health.code = Code::ServiceVersionMismatch.as_str();
                    }
                }
            }
        }
        if health.state == State::Running {
            health.code = "SERVICE_RUNNING";
        }
        fill_text(&mut health);
        health
    }

    /// Writes the sentence and the next step for a measured state.
    fn fill_text(health: &mut Health) {
        if health.state == State::Running {
            health.message = "Служба защиты работает.".to_string();
            health.hint = String::new();
            health.retryable = false;
            return;
        }
        let code = Code::from_str(health.code).unwrap_or(Code::ServiceUnresponsive);
        health.message = code.message().to_string();
        health.hint = code.hint().to_string();
        health.retryable = code.retryable() || health.state == State::Stopped;
    }

    /// Makes sure the service is running, starting it when allowed.
    ///
    /// Returns the final measurement: the caller always knows which state it
    /// ended in instead of assuming the start worked.
    pub fn ensure_running(timeout: std::time::Duration) -> Health {
        let first = probe();
        if first.state == State::Running {
            return first;
        }
        if first.state == State::NotInstalled {
            return first;
        }
        if first.state == State::Stopped {
            let _ = start_service();
        }
        let deadline = std::time::Instant::now() + timeout;
        let mut health = first;
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(200));
            health = probe();
            if health.state == State::Running {
                return health;
            }
            if matches!(health.state, State::NotInstalled | State::VersionMismatch) {
                return health;
            }
        }
        health
    }
}

#[cfg(windows)]
pub use platform::{ensure_running, probe, start_service};

#[cfg(not(windows))]
pub fn probe() -> Health {
    let mut health = Health::new(State::NotInstalled, "SERVICE_NOT_INSTALLED");
    health.message = "Служба защиты доступна только в Windows.".to_string();
    health.hint = String::new();
    health
}

#[cfg(not(windows))]
pub fn ensure_running(_timeout: std::time::Duration) -> Health {
    probe()
}

#[cfg(not(windows))]
pub fn start_service() -> Result<(), u32> {
    Err(1)
}

#[cfg(not(windows))]
pub fn version_stamp_path() -> std::path::PathBuf {
    std::path::PathBuf::from("service-version.json")
}
