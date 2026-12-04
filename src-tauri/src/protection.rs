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
    serde_json::to_value(&status)
        .map_err(|_| "Служба VPN вернула неожиданный ответ.".to_string())
}

/// Reads the redacted technical report for the diagnostics screen.
#[command]
pub async fn diagnostics_report() -> Result<String, String> {
    crate::vpn_engine::diagnostics().await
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
    serde_json::to_value(&status)
        .map_err(|_| "Служба VPN вернула неожиданный ответ.".to_string())
}

/// Asks the service to remove ByMeVPN routes and reset adapter DNS.
///
/// Used at startup, where the app may find the network left over from a
/// previous process that was killed. It needs no elevation here: the service
/// owns those operations.
pub fn network_recover_blocking() -> Result<(), String> {
    crate::vpn_engine::call(bymevpn_service::protocol::Command::NetworkRecover)?;
    Ok(())
}

/// Releases protection from the exit path, where the process may not live long
/// enough to schedule another task.
pub fn disarm_blocking() {
    let _ = crate::vpn_engine::call(bymevpn_service::protocol::Command::KillSwitchSet {
        enabled: false,
    });
}
