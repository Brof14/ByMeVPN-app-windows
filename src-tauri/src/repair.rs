//! One-button repair for a tunnel Windows left half-applied.
//!
//! The window never changes routes or adapters itself: it asks the privileged
//! service to re-check the tunnel, and if the service is not connected it asks
//! it to restore the network. Both calls are already used by the connect path,
//! so this adds no new privileged surface.

use tauri::{command, AppHandle, State};

use crate::service::{AppState, TunnelMetrics};

/// Re-checks the tunnel and restores routes and DNS when nothing is connected.
///
/// The result is the same status the window polls, so the screen reflects the
/// measured state instead of a claim that the repair worked.
#[command]
pub async fn vpn_repair(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TunnelMetrics, String> {
    crate::protection::ensure_service_ready().await?;
    {
        // The service serialises its own operations; this gate only keeps a
        // repair from racing a connect or a stop from the window.
        let _gate = state.connection_gate.lock().await;
        crate::vpn_engine::repair().await?;
    }
    let connected = crate::vpn_engine::status()
        .await
        .map(|status| status.vpn.connected)
        .unwrap_or(false);
    if !connected {
        // A killed process can leave routes and DNS behind. Restoring them
        // here is the same call the startup cleanup uses.
        let _ = crate::protection::network_recover().await;
    }
    crate::service::vpn_status(app, state).await
}
