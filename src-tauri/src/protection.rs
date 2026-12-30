//! Desktop-side client for the privileged service: status and the kill switch.
//!
//! This module contains no privileged operation of its own. It opens the local
//! named pipe, sends typed commands and returns the service's honest answer.
//! There is no command that takes a path, a program or a shell line, so the app
//! cannot use the service as a general elevation oracle.

use serde_json::Value;
use tauri::command;

/// Reads the whole service state: VPN engine, kill switch and filters.
#[command]
pub async fn service_status() -> Result<Value, String> {
    let status = crate::vpn_engine::status().await?;
    serde_json::to_value(&status).map_err(|_| "Служба VPN вернула неожиданный ответ.".to_string())
}

/// Reads the redacted technical report for the diagnostics screen.
#[command]
pub async fn diagnostics_report() -> Result<String, String> {
    crate::vpn_engine::diagnostics().await
}

/// What the protection service really is: registered, starting, running,
/// unreachable, or from another version. The window uses this instead of
/// turning every transport failure into "reinstall the app".
#[command]
pub async fn service_health() -> Result<crate::service_health::Health, String> {
    tauri::async_runtime::spawn_blocking(crate::service_health::probe)
        .await
        .map_err(|_| "Не удалось проверить службу защиты.".to_string())
}

/// Prepares the protection service for a connection.
///
/// The client is allowed to start its own service, so a service that is
/// stopped after a reboot, is still starting after an update or was restarted
/// by Windows recovery is brought up here instead of failing the attempt with
/// "reinstall the app". The rejection carries the service's measured state.
pub async fn ensure_service_ready() -> Result<(), String> {
    let health = tauri::async_runtime::spawn_blocking(|| {
        crate::service_health::ensure_running(std::time::Duration::from_secs(20))
    })
    .await
    .map_err(|_| "Не удалось проверить службу защиты.".to_string())?;
    if health.state.is_usable() {
        return Ok(());
    }
    Err(crate::service_health::describe(&health))
}

/// The service's own log tail, read through the pipe.
///
/// The application never opens the service's files: they belong to SYSTEM, and
/// reading them directly would either fail or require rights the window must
/// not have. The service redacts secrets before answering.
#[command]
pub async fn service_logs(max_bytes: Option<u32>) -> Result<serde_json::Value, String> {
    let limit = max_bytes.unwrap_or(64 * 1024).clamp(4096, 512 * 1024);
    let status = tauri::async_runtime::spawn_blocking(move || {
        crate::vpn_engine::call(bymevpn_service::protocol::Command::Logs { max_bytes: limit })
    })
    .await
    .map_err(|_| crate::vpn_engine::service_unavailable())??;
    let logs = status
        .and_then(|status| status.logs)
        .ok_or_else(|| "Служба защиты не передала журнал.".to_string())?;
    serde_json::to_value(logs).map_err(|_| "Служба защиты вернула неожиданный журнал.".to_string())
}

/// Reads the current kernel protection state.
#[command]
pub async fn kill_switch_status() -> Result<Value, String> {
    service_status().await
}

/// Asks the service to arm or disarm the kernel kill switch.
#[command]
pub async fn kill_switch_set(enabled: bool) -> Result<Value, String> {
    let status = tauri::async_runtime::spawn_blocking(move || {
        crate::vpn_engine::call(bymevpn_service::protocol::Command::KillSwitchSet { enabled })
    })
    .await
    .map_err(|_| crate::vpn_engine::service_unavailable())??;
    let status = status.ok_or_else(|| "Служба VPN не подтвердила команду.".to_string())?;
    serde_json::to_value(&status).map_err(|_| "Служба VPN вернула неожиданный ответ.".to_string())
}

/// Asks the service to remove ByMeVPN routes and reset adapter DNS.
///
/// Used at startup, where the app may find the network left over from a
/// previous process that was killed. It needs no elevation here: the service
/// owns those operations.
pub fn network_recover_blocking() -> Result<(), String> {
    // A window startup is not evidence that the tunnel is stale. Ask the
    // service first and leave a connected or repairing service-owned tunnel
    // untouched; only recover routes when the authoritative state is idle.
    let status = crate::vpn_engine::request_blocking(bymevpn_service::protocol::Command::Status)
        .map_err(|problem| problem.to_string())?
        .ok_or_else(crate::vpn_engine::service_unavailable)?;
    if status.vpn.connected
        || matches!(
            status.vpn.state.as_str(),
            "connected" | "repairing" | "starting" | "verifying" | "probing"
        )
    {
        return Ok(());
    }
    crate::vpn_engine::request_blocking(bymevpn_service::protocol::Command::NetworkRecover)
        .map_err(|problem| problem.to_string())?;
    Ok(())
}

/// Async form for the connect path. Cleanup must run in the SYSTEM service:
/// the desktop client is not elevated and Windows rejects route deletion from
/// it, which used to surface as a permanent "restore the network" error.
pub async fn network_recover() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(network_recover_blocking)
        .await
        .map_err(|_| "Не удалось завершить восстановление сети Windows.".to_string())?
}

/// Releases protection from the exit path, where the process may not live long
/// enough to schedule another task.
pub fn disarm_blocking() {
    let _ = crate::vpn_engine::call(bymevpn_service::protocol::Command::KillSwitchSet {
        enabled: false,
    });
}
