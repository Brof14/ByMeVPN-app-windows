#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api_transport;
mod egress;
mod google_desktop;
mod installed_apps;
mod latency;
mod net_watch;
mod process_util;
mod protection;
mod service;
mod service_health;
mod tun_health;
mod update_state;
mod updater;
mod updater_helper;
mod vpn_engine;
mod window_layout;

use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Manager, RunEvent, WindowEvent,
};
#[cfg(all(debug_assertions, windows))]
use tauri_plugin_deep_link::DeepLinkExt;

fn main() {
    // The elevated copy that restores a previous version does one job and ends.
    if let Some(request) = updater_helper::rollback_request() {
        std::process::exit(updater_helper::run_rollback(request));
    }
    tauri::Builder::default()
        .manage(service::AppState::default())
        .plugin(tauri_plugin_deep_link::init())
        .setup(|app| {
            // Update helper mode: this process installs an update whose window
            // has already closed. It shows the progress window and drives the
            // installation, and none of the VPN window's machinery runs here.
            if let Some(request) = updater_helper::helper_request() {
                if let Some(main_window) = app.get_webview_window("main") {
                    let _ = main_window.hide();
                }
                updater_helper::start(app.handle(), request);
                return Ok(());
            }
            // The update helper's window belongs to the helper process only.
            if let Some(updater_window) = app.get_webview_window("updater") {
                let _ = updater_window.hide();
            }
            if let Some(window) = app.get_webview_window("main") {
                window_layout::fit_to_monitor(&window)?;
                // The window starts hidden so the update helper, which builds
                // the same configuration, never flashes a VPN window before its
                // own progress window appears.
                let _ = window.show();
            }
            // A previous process may have been killed with a tunnel running.
            // The service, not this process, is what can repair routes and DNS.
            // This runs after the first frame: it used to be a blocking pipe
            // call before the window was shown, so every start waited for the
            // service even when nothing was left to clean.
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
            let open = MenuItem::with_id(app, "open", "Открыть ByMeVPN", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("ByMeVPN")
                .icon(app.default_window_icon().expect("application icon").clone())
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show_main_window(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                })
                .build(app)?;
            #[cfg(all(debug_assertions, windows))]
            app.deep_link().register_all()?;
            // Native tunnel surveillance must continue even if the WebView is
            // minimized/hidden; frontend visibilitychange stops UI polling.
            // The service supervises the core and repairs the adapter; this
            // loop only reacts to a physical link change and to a tunnel that
            // went down, and it never spawns a privileged command itself.
            // Finish what an update started: confirm the running version, the
            // service and the pipe, then report the outcome once.
            let recovery = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let _ = crate::updater::startup_recovery(&recovery).await;
            });
            let watchdog = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
                interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut physical_link = crate::net_watch::current_interface_index();
                let mut was_connected = false;
                loop {
                    interval.tick().await;
                    // Wi-Fi → Ethernet, a new Wi-Fi network or a lost link are
                    // Android's ConnectivityManager events. Sample the physical
                    // path before polling status so the tunnel re-probes now
                    // instead of serving the old adapter's proof for 20 s.
                    let link = crate::net_watch::current_interface_index();
                    let event = crate::net_watch::classify(physical_link, link);
                    physical_link = link;
                    if crate::net_watch::requires_immediate_probe(event) {
                        service::on_physical_network_change(&watchdog, link.is_some());
                    }
                    let status = service::vpn_status(
                        watchdog.clone(),
                        watchdog.state::<service::AppState>(),
                    )
                    .await;
                    let connected = status
                        .as_ref()
                        .map(|metrics| metrics.connected)
                        .unwrap_or(false);
                    let dropped = was_connected && !connected;
                    was_connected = connected;
                    if connected {
                        continue;
                    }
                    if let Ok(metrics) = &status {
                        if metrics.proof == "network_recovery_required" {
                            // Repair already failed; the UI keeps that visible and
                            // retrying every 2 s would only thrash the network stack.
                            continue;
                        }
                    }
                    if dropped {
                        // A tunnel that was up and is now down already had its
                        // routes and DNS restored by the service.
                    }
                    // Retrying while offline only burns attempts on a network
                    // that does not exist yet; the restored link resets the
                    // backoff and reconnects on the following tick.
                    if link.is_some() {
                        service::auto_reconnect_if_due(watchdog.clone()).await;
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
            updater_helper::helper_progress,
            updater_helper::helper_close,
            protection::kill_switch_status,
            protection::service_health,
            protection::service_logs,
            protection::kill_switch_set,
            protection::service_status,
            protection::diagnostics_report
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

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}
