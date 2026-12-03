//! Desktop-side client for the privileged ByMeVPN service.
//!
//! This module contains no privileged operation of its own. It opens a local
//! named pipe, sends typed commands and returns the service's honest status.
//! There is no command that takes a path, a program or a shell line, so the
//! client cannot use the service as a general elevation oracle.

use serde_json::Value;
use tauri::command;

/// Reads the current kernel protection state.
#[command]
pub async fn kill_switch_status() -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(status_sync)
        .await
        .map_err(|_| "Служба защиты недоступна.".to_string())?
}

/// Asks the service to arm or disarm the kernel kill switch.
#[command]
pub async fn kill_switch_set(enabled: bool) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || set_sync(enabled))
        .await
        .map_err(|_| "Служба защиты недоступна.".to_string())?
}

#[cfg(windows)]
fn status_sync() -> Result<Value, String> {
    use bymevpn_service::ipc::client::ServiceClient;
    let mut client = ServiceClient::connect().map_err(service_error)?;
    let status = client.status().map_err(service_error)?;
    serde_json::to_value(&status)
        .map_err(|_| "Служба защиты вернула неожиданный ответ.".to_string())
}

#[cfg(not(windows))]
fn status_sync() -> Result<Value, String> {
    Err("Защита сети доступна только в Windows.".to_string())
}

#[cfg(windows)]
fn set_sync(enabled: bool) -> Result<Value, String> {
    use bymevpn_service::ipc::client::ServiceClient;
    use bymevpn_service::protocol::Command;
    let mut client = ServiceClient::connect().map_err(service_error)?;
    let status = client
        .call(Command::KillSwitchSet { enabled })
        .map_err(service_error)?
        .ok_or_else(|| "Служба защиты не подтвердила команду.".to_string())?;
    serde_json::to_value(&status)
        .map_err(|_| "Служба защиты вернула неожиданный ответ.".to_string())
}

#[cfg(not(windows))]
fn set_sync(_enabled: bool) -> Result<Value, String> {
    Err("Защита сети доступна только в Windows.".to_string())
}

/// Tells the service which endpoint the tunnel uses, then arms protection if
/// the user asked for it. Called after a tunnel is fully verified.
pub async fn on_tunnel_up(host: String, port: u16, enabled: bool) {
    if !enabled {
        return;
    }
    let _ = tauri::async_runtime::spawn_blocking(move || endpoint_and_arm(&host, port)).await;
}

/// Drops protection after an intentional disconnect so the machine gets its
/// normal internet back. An unexpected crash cannot reach this path, and the
/// kernel filters then stay in place until the service reconciles them.
pub async fn on_tunnel_down() {
    let _ = tauri::async_runtime::spawn_blocking(disable_sync).await;
}

/// Synchronous release used by the exit path, where the process may not live
/// long enough to schedule another task.
pub fn disarm_blocking() {
    let _ = disable_sync();
}

#[cfg(windows)]
fn endpoint_and_arm(host: &str, port: u16) -> Result<(), String> {
    use bymevpn_service::ipc::client::ServiceClient;
    use bymevpn_service::protocol::Command;
    let mut client = ServiceClient::connect().map_err(service_error)?;
    client
        .call(Command::EndpointSet {
            host: host.to_string(),
            port,
        })
        .map_err(service_error)?;
    client
        .call(Command::KillSwitchSet { enabled: true })
        .map_err(service_error)?;
    Ok(())
}

#[cfg(not(windows))]
fn endpoint_and_arm(_host: &str, _port: u16) -> Result<(), String> {
    Err("Защита сети доступна только в Windows.".to_string())
}

#[cfg(windows)]
fn disable_sync() -> Result<(), String> {
    use bymevpn_service::ipc::client::ServiceClient;
    use bymevpn_service::protocol::Command;
    let mut client = ServiceClient::connect().map_err(service_error)?;
    client
        .call(Command::KillSwitchSet { enabled: false })
        .map_err(service_error)?;
    Ok(())
}

#[cfg(not(windows))]
fn disable_sync() -> Result<(), String> {
    Ok(())
}

/// Maps an internal transport error to a plain Russian sentence. Details stay
/// in the client log; the user never sees a pipe name or a Windows code.
#[cfg(windows)]
fn service_error(error: bymevpn_service::ipc::client::ClientError) -> String {
    use bymevpn_service::ipc::client::ClientError;
    match error {
        ClientError::Refused(message) => message,
        ClientError::BadHandshake => "Служба защиты не приняла запрос.".to_string(),
        ClientError::Pipe(_) => "Служба защиты недоступна.".to_string(),
    }
}
