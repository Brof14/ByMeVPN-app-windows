#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api_transport;
mod egress;
mod google_desktop;
mod installed_apps;
mod latency;
mod latency_cache;
mod net_watch;
mod process_util;
mod protection;
mod repair;
mod service;
mod service_health;
mod settings;
mod support_report;
mod tray;
mod tun_health;
mod update_state;
mod updater;
mod vpn_engine;
mod window_layout;

use tauri::{Manager, RunEvent, WindowEvent};
#[cfg(all(debug_assertions, windows))]
use tauri_plugin_deep_link::DeepLinkExt;

fn main() {
    tauri::Builder::default()
        .manage(service::AppState::default())
        // A shortcut or taskbar click starts a second process. Hand it to the
        // window that is already running instead of opening a duplicate.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_deep_link::init())
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                window_layout::fit_to_monitor(&window)?;
                // The window starts hidden and is shown after the first frame is
                // ready, so the user never sees an unpainted white window.
                let _ = window.show();
            }
            // A previous process may have been killed with a tunnel running.
            // The service, not this process, is what can repair routes and DNS.
            // This runs after the first frame: it used to be a blocking pipe
            // call before the window was shown, so every start waited for the
            // service even when nothing was left to clean.
            // Warm the pinned engine while the user is still looking at the
            // window: the first cold read of the 16 MB core is a large part of
            // the first connection's delay. Nothing is started or changed.
            tauri::async_runtime::spawn(async move {
                if crate::protection::ensure_service_ready().await.is_ok() {
                    let _ = crate::vpn_engine::prewarm().await;
                }
            });
            let clean = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let failed = tauri::async_runtime::spawn_blocking(|| {
                    crate::protection::network_recover_blocking().is_err()
                })
                .await
                .unwrap_or(true);
                if failed {
                    if let Ok(mut required) = clean
                        .state::<service::AppState>()
                        .network_recovery_required
                        .lock()
                    {
                        *required = true;
                    }
                }
            });
            tray::setup(app.handle())?;
            #[cfg(all(debug_assertions, windows))]
            app.deep_link().register_all()?;
            // Finish what an update started: confirm the running version, the
            // service and the pipe, then report the outcome once.
            let recovery = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let _ = crate::updater::startup_recovery(&recovery).await;
            });
            // Keep tray state and public-route observations current.
            // The native watchdog never creates a new VPN session; a confirmed
            // drop is retried by the user's bounded auto-reconnect preference.
            let watchdog = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut physical_link = crate::net_watch::current_interface_index();
                let mut previously_connected = false;
                loop {
                    interval.tick().await;
                    let link = crate::net_watch::current_interface_index();
                    let event = crate::net_watch::classify(physical_link, link);
                    physical_link = link;
                    if crate::net_watch::requires_immediate_probe(event) {
                        service::on_physical_network_change(&watchdog, link.is_some());
                    }
                    // A failed status read is not a disconnect. Preserve the
                    // last confirmed tray/UI state until the service answers.
                    if let Ok(metrics) = service::vpn_status(
                        watchdog.clone(),
                        watchdog.state::<service::AppState>(),
                    )
                    .await
                    {
                        let connected = metrics.connected;
                        tray::set_connected(&watchdog, connected);
                        // The WebView owns bounded retry policy; tell it only about
                        // an authoritative connected -> disconnected transition.
                        if crate::net_watch::should_emit_disconnect(
                            previously_connected,
                            connected,
                        ) {
                            let _ = watchdog.emit("vpn-watchdog-disconnected", ());
                        }
                        previously_connected = connected;
                    }
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            api_transport::api_transport_encrypted,
            service::auth_login,
            service::auth_request_password_reset,
            service::auth_register,
            service::auth_google,
            service::auth_google_desktop,
            service::telegram_create_session,
            service::telegram_check_session,
            service::telegram_cancel_session,
            service::auth_logout,
            service::auth_delete_account,
            service::auth_session_generation,
            service::restore_session,
            service::account_snapshot,
            service::get_servers,
            service::get_plans,
            service::get_auto_renewal,
            service::enable_auto_renewal,
            service::cancel_auto_renewal,
            service::activate_trial,
            service::create_payment,
            service::check_payment,
            service::get_trial_offer,
            service::create_paid_trial,
            service::get_whitelist_packages,
            service::create_whitelist_payment,
            service::check_whitelist_payment,
            service::get_pending_payment,
            service::delete_device,
            service::vpn_start,
            service::vpn_cancel_connect,
            service::vpn_stop,
            service::vpn_status,
            service::vpn_health_report,
            service::get_settings,
            service::save_setting,
            service::list_installed_apps,
            service::startup_enabled,
            service::set_startup,
            service::window_minimize,
            service::window_toggle_maximize,
            service::window_close,
            service::open_external_url,
            service::open_support_email,
            updater::update_check,
            updater::update_install,
            updater::update_status,
            updater::update_acknowledge,
            protection::kill_switch_status,
            protection::service_health,
            protection::service_logs,
            protection::kill_switch_set,
            net_watch::public_route_available,
            protection::service_status,
            protection::diagnostics_report,
            repair::vpn_repair,
            support_report::vpn_support_report
        ])
        .build(tauri::generate_context!())
        .expect("ByMeVPN failed to start")
        .run(|app_handle, event| {
            if let RunEvent::WindowEvent {
                label,
                event: WindowEvent::CloseRequested { api, .. },
                ..
            } = &event
            {
                if label == "main"
                    && service::load_settings(app_handle)["stayConnectedInBackground"]
                        == serde_json::Value::Bool(true)
                {
                    api.prevent_close();
                    if let Some(window) = app_handle.get_webview_window("main") {
                        let _ = window.hide();
                    }
                }
            }
            if matches!(event, RunEvent::ExitRequested { .. }) {
                // The service stops the core, restores routes and DNS and only
                // then releases the kill switch, so a normal exit never leaves
                // the machine without internet. The second call covers the case
                // where protection was armed without a tunnel.
                crate::vpn_engine::stop_blocking();
                crate::protection::disarm_blocking();
                if let Some(state) = app_handle.try_state::<service::AppState>() {
                    if let Ok(mut lock) = state.tunnel.lock() {
                        lock.take();
                    }
                    if let Ok(mut required) = state.network_recovery_required.lock() {
                        *required = false;
                    }
                }
            }
        });
}

pub(crate) fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
