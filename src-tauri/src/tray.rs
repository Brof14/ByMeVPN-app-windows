//! The notification-area icon and its menu.
//!
//! The menu exists so a hidden ByMeVPN is still usable without opening the
//! window: the state is visible, the tunnel can be switched on or off, and
//! the settings or the window are one click away.

use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager,
};

/// Builds the menu for the given tunnel state.
fn menu(app: &AppHandle, connected: bool) -> tauri::Result<Menu<tauri::Wry>> {
    let status = MenuItem::with_id(
        app,
        "status",
        if connected {
            "VPN подключён"
        } else {
            "VPN выключен"
        },
        false,
        None::<&str>,
    )?;
    let open = MenuItem::with_id(app, "open", "Открыть ByMeVPN", true, None::<&str>)?;
    let toggle = MenuItem::with_id(
        app,
        "toggle",
        if connected {
            "Отключить VPN"
        } else {
            "Подключить VPN"
        },
        true,
        None::<&str>,
    )?;
    let settings = MenuItem::with_id(app, "settings", "Настройки", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;
    let first = PredefinedMenuItem::separator(app)?;
    let second = PredefinedMenuItem::separator(app)?;
    Menu::with_items(
        app,
        &[&status, &first, &open, &toggle, &settings, &second, &quit],
    )
}

/// Creates the tray icon. Its menu is replaced when the tunnel state changes.
pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let initial = menu(app, false)?;
    TrayIconBuilder::with_id("main")
        .menu(&initial)
        .tooltip("ByMeVPN")
        .icon(app.default_window_icon().expect("application icon").clone())
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => crate::show_main_window(app),
            "toggle" => toggle(app.clone()),
            "settings" => {
                crate::show_main_window(app);
                let _ = app.emit("tray-navigate", "tab-settings");
            }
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
                crate::show_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// Updates the tooltip and the menu after the tunnel state changed.
pub fn set_connected(app: &AppHandle, connected: bool) {
    let Some(tray) = app.tray_by_id("main") else {
        return;
    };
    let _ = tray.set_tooltip(Some(if connected {
        "ByMeVPN — подключено"
    } else {
        "ByMeVPN — выключено"
    }));
    if let Ok(rebuilt) = menu(app, connected) {
        let _ = tray.set_menu(Some(rebuilt));
    }
}

/// Connects or disconnects from the tray without opening the window.
fn toggle(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let connected = crate::vpn_engine::status()
            .await
            .map(|status| status.vpn.connected)
            .unwrap_or(false);
        let state = app.state::<crate::service::AppState>();
        if connected {
            let _ = crate::service::vpn_stop(app.clone(), state).await;
            set_connected(&app, false);
            return;
        }
        let settings = crate::service::load_settings(&app);
        let code = settings
            .get("selectedServerCode")
            .and_then(|value| value.as_str())
            .unwrap_or("auto");
        let node = (code != "auto").then(|| code.to_string());
        match crate::service::vpn_start(app.clone(), state, node).await {
            Ok(metrics) => set_connected(&app, metrics.connected),
            Err(_) => set_connected(&app, false),
        }
    });
}
