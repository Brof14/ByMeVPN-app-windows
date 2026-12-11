//! Desktop-side client of the privileged VPN engine.
//!
//! Everything privileged lives in the service: the core process, the TUN
//! adapter, routes, DNS and the kill switch. This module only speaks the typed
//! pipe protocol and returns the service's own status. It never spawns a
//! process, never writes a configuration and never needs administrator rights.

/// The sentence used when the pipe could not be reached and the service's own
/// state could not be read either.
///
/// It deliberately makes no claim about the installation: a service that is
/// still starting, one that is restarting after an update and one that was
/// never registered all produce the same transport error, and sending every
/// user to the installer for all three was wrong. `service_health` supplies
/// the specific sentence whenever it can be read.
pub fn service_unavailable() -> String {
    "Служба защиты не ответила. Нажмите «Повторить».".to_string()
}

#[cfg(windows)]
mod platform {
    use bymevpn_service::ipc::client::{ClientError, ServiceClient};
    use bymevpn_service::protocol::{Command, ProbeReport, StatusReport, TunnelSpec};

    use super::service_unavailable;

    /// Maps a transport error to a plain Russian sentence. The user never sees
    /// a pipe name, a service state or a Windows code.
    ///
    /// A pipe that cannot be opened is not a verdict about the installation, so
    /// the service is measured before anything is said: a service that is still
    /// starting, stopped after a reboot or restarting after an update is
    /// described as such instead of being reported as missing.
    pub fn error_text(error: ClientError) -> String {
        match error {
            ClientError::Failed(problem) => problem.to_string(),
            ClientError::BadHandshake => {
                "Версии приложения и службы защиты не совпали. Запустите установщик ByMeVPN ещё раз."
                    .to_string()
            }
            ClientError::Pipe(_) => {
                let health = crate::service_health::probe();
                let measured = crate::service_health::describe(&health);
                // A service that measures as running still failed this one
                // call, so its state is not the explanation and the neutral
                // sentence is the honest one.
                if health.state.is_usable() || measured.is_empty() {
                    service_unavailable()
                } else {
                    measured
                }
            }
        }
    }

    /// Connects, runs one typed command and returns the status it produced.
    pub fn call(command: Command) -> Result<Option<StatusReport>, String> {
        let mut client = ServiceClient::connect().map_err(error_text)?;
        client.call(command).map_err(error_text)
    }

    pub async fn probe(spec: TunnelSpec) -> Result<ProbeReport, String> {
        let status = tauri::async_runtime::spawn_blocking(move || {
            call(Command::TunnelProbe { tunnel: spec })
        })
        .await
        .map_err(|_| service_unavailable())??;
        status
            .and_then(|status| status.probe)
            .ok_or_else(|| "Служба VPN не подтвердила проверку сервера.".to_string())
    }

    /// Warms the pinned engine before the user presses connect.
    pub async fn prewarm() -> Result<(), String> {
        tauri::async_runtime::spawn_blocking(|| call(Command::Prewarm))
            .await
            .map_err(|_| service_unavailable())??;
        Ok(())
    }

    pub async fn start(spec: TunnelSpec) -> Result<StatusReport, String> {
        let status = tauri::async_runtime::spawn_blocking(move || {
            call(Command::TunnelStart { tunnel: spec })
        })
        .await
        .map_err(|_| service_unavailable())??;
        status.ok_or_else(|| "Служба VPN не подтвердила подключение.".to_string())
    }

    pub async fn stop() -> Result<(), String> {
        tauri::async_runtime::spawn_blocking(|| call(Command::TunnelStop))
            .await
            .map_err(|_| service_unavailable())??;
        Ok(())
    }

    pub fn stop_blocking() {
        let _ = call(Command::TunnelStop);
    }

    pub async fn repair() -> Result<(), String> {
        tauri::async_runtime::spawn_blocking(|| call(Command::TunnelRepair))
            .await
            .map_err(|_| service_unavailable())??;
        Ok(())
    }

    /// Blocking status read for callers that cannot await: startup recovery,
    /// service discovery and the update helper. The service's structured
    /// problem is preserved instead of being flattened into one sentence, so
    /// "still starting" and "not installed" stay distinguishable.
    pub fn status_blocking() -> Result<StatusReport, bymevpn_service::errors::Problem> {
        use bymevpn_service::errors::{Code, Problem};
        let mapped = |error: ClientError| match error {
            ClientError::Failed(problem) => problem,
            ClientError::BadHandshake => Problem::new(Code::IpcProtocolMismatch),
            ClientError::Pipe(_) => Problem::new(Code::IpcUnavailable),
        };
        let mut client = ServiceClient::connect().map_err(mapped)?;
        client
            .call(Command::Status)
            .map_err(mapped)?
            .ok_or_else(|| Problem::new(Code::ServiceUnresponsive))
    }

    pub async fn status() -> Result<StatusReport, String> {
        let status = tauri::async_runtime::spawn_blocking(|| call(Command::Status))
            .await
            .map_err(|_| service_unavailable())??;
        status.ok_or_else(|| service_unavailable())
    }

    pub async fn diagnostics() -> Result<String, String> {
        let status = tauri::async_runtime::spawn_blocking(|| call(Command::Diagnostics))
            .await
            .map_err(|_| service_unavailable())??;
        status
            .and_then(|status| status.diagnostics)
            .ok_or_else(|| service_unavailable())
    }
}

#[cfg(windows)]
pub use platform::*;

#[cfg(not(windows))]
mod unavailable {
    use super::service_unavailable;

    pub fn call(
        _command: bymevpn_service::protocol::Command,
    ) -> Result<Option<bymevpn_service::protocol::StatusReport>, String> {
        Err(service_unavailable())
    }

    pub async fn probe(
        _spec: bymevpn_service::protocol::TunnelSpec,
    ) -> Result<bymevpn_service::protocol::ProbeReport, String> {
        Err(service_unavailable())
    }

    pub async fn start(
        _spec: bymevpn_service::protocol::TunnelSpec,
    ) -> Result<bymevpn_service::protocol::StatusReport, String> {
        Err(service_unavailable())
    }

    pub async fn stop() -> Result<(), String> {
        Err(service_unavailable())
    }

    pub async fn prewarm() -> Result<(), String> {
        Err(service_unavailable())
    }

    pub fn stop_blocking() {}

    pub fn status_blocking(
    ) -> Result<bymevpn_service::protocol::StatusReport, bymevpn_service::errors::Problem> {
        Err(bymevpn_service::errors::Problem::new(
            bymevpn_service::errors::Code::ServiceNotInstalled,
        ))
    }

    pub async fn repair() -> Result<(), String> {
        Err(service_unavailable())
    }

    pub async fn status() -> Result<bymevpn_service::protocol::StatusReport, String> {
        Err(service_unavailable())
    }

    pub async fn diagnostics() -> Result<String, String> {
        Err(service_unavailable())
    }
}

#[cfg(not(windows))]
pub use unavailable::*;
