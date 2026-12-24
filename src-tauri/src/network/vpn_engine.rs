//! Typed client for the privileged Windows VPN service.
//!
//! The desktop process has one transport surface: send a closed protocol
//! command and receive the service's authoritative status. Platform details,
//! error translation and named-pipe handling stay private to this module.

use bymevpn_service::errors::{Code, Problem};
use bymevpn_service::protocol::{Command, StatusReport};

pub(crate) const SERVICE_UNAVAILABLE_MESSAGE: &str =
    "Служба VPN не установлена или не запущена. Переустановите приложение, чтобы восстановить защиту.";

#[cfg(windows)]
mod platform {
    use super::{Code, Command, Problem, StatusReport};
    use bymevpn_service::ipc::client::{ClientError, ServiceClient};

    fn map_error(error: ClientError) -> Problem {
        match error {
            ClientError::Failed(problem) => problem,
            ClientError::BadHandshake => Problem::new(Code::IpcProtocolMismatch),
            ClientError::Pipe(_) => Problem::new(Code::IpcUnavailable),
        }
    }

    pub(super) fn request_blocking(command: Command) -> Result<Option<StatusReport>, Problem> {
        let mut client = ServiceClient::connect().map_err(map_error)?;
        client.call(command).map_err(map_error)
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{Code, Command, Problem, StatusReport};

    pub(super) fn request_blocking(_command: Command) -> Result<Option<StatusReport>, Problem> {
        Err(Problem::new(Code::ServiceNotInstalled))
    }
}

/// Sends one typed command through the authenticated service pipe.
///
/// Blocking I/O is isolated from the Tauri async executor. A missing response
/// remains distinct from an IPC error so each caller can apply its own
/// command-specific fallback without inventing a service state.
pub async fn request(command: Command) -> Result<Option<StatusReport>, String> {
    tauri::async_runtime::spawn_blocking(move || request_blocking(command))
        .await
        .map_err(|_| Problem::new(Code::ServiceUnresponsive).to_string())?
        .map_err(|problem| problem.to_string())
}

/// Synchronous variant for startup, shutdown and health paths that cannot
/// await. It returns the service's structured error unchanged.
pub fn request_blocking(command: Command) -> Result<Option<StatusReport>, Problem> {
    platform::request_blocking(command)
}

/// Best-effort synchronous shutdown used by the desktop exit handler.
pub fn stop_blocking() {
    let _ = request_blocking(Command::TunnelStop);
}


/// Compatibility facade for the remaining desktop protection commands.
/// New call sites should prefer `request` so command-specific response handling
/// stays explicit.
pub fn call(command: Command) -> Result<Option<StatusReport>, String> {
    request_blocking(command).map_err(|problem| problem.to_string())
}

/// Returns the complete status produced by the service.
pub async fn status() -> Result<StatusReport, String> {
    request(Command::Status)
        .await?
        .ok_or_else(service_unavailable)
}

/// Returns the redacted diagnostics text supplied by the service.
pub async fn diagnostics() -> Result<String, String> {
    request(Command::Diagnostics)
        .await?
        .and_then(|status| status.diagnostics)
        .ok_or_else(service_unavailable)
}

/// User-facing recovery message for an unavailable privileged service.
pub fn service_unavailable() -> String {
    SERVICE_UNAVAILABLE_MESSAGE.to_string()
}
