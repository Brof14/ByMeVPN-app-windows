use super::*;

pub(super) fn default_settings() -> Value {
    json!({
        "autoStart": false,
        "autoConnect": false,
        "autoReconnect": true,
        "stayConnectedInBackground": true,
        "bypassRu": true,
        "splitTunneling": false,
        "splitTunnelingApps": [],
        "adBlock": "none",
        "dnsMode": "cloudflare",
        "killSwitch": false,
        "language": "system",
        "backgroundUpdates": true,
        "selectedServerCode": "auto"
    })
}

pub(super) fn validate_setting(key: &str, value: &Value) -> Result<(), String> {
    match key {
        "autoStart" | "autoConnect" | "autoReconnect" | "backgroundUpdates" | "bypassRu"
        | "splitTunneling" => {
            if !value.is_boolean() {
                return Err("Эта настройка должна иметь значение вкл./выкл.".into());
            }
        }
        "splitTunnelingApps" => {
            let apps = value
                .as_array()
                .ok_or("Список исключённых приложений имеет неверный формат.")?;
            if apps.len() > 256 {
                return Err("Слишком много исключённых приложений.".into());
            }
            for app in apps {
                let path = app
                    .as_str()
                    .ok_or("Некорректный путь приложения в списке исключений.")?;
                if path.len() < 4
                    || path.len() > 260
                    || path.chars().any(|c| c.is_control())
                    || !path.to_ascii_lowercase().ends_with(".exe")
                {
                    return Err("Некорректный путь приложения в списке исключений.".into());
                }
            }
        }
        "stayConnectedInBackground" => {
            if !value.is_boolean() {
                return Err("Эта настройка должна иметь значение вкл./выкл.".into());
            }
        }
        "killSwitch" => {
            if value != &Value::Bool(false) {
                return Err("Функция будет доступна после проверки безопасности Windows.".into());
            }
        }
        "adBlock" => {
            if !matches!(value.as_str(), Some("none" | "basic" | "recommended")) {
                return Err("Неизвестный режим блокировки рекламы.".into());
            }
        }
        "dnsMode" => {
            if !matches!(value.as_str(), Some("cloudflare" | "adguard" | "google")) {
                return Err("Неизвестный DNS-провайдер.".into());
            }
        }
        "language" => {
            if !matches!(value.as_str(), Some("ru" | "en" | "system")) {
                return Err("Приложение поддерживает RU, EN и язык системы.".into());
            }
        }
        "selectedServerCode" => {
            let code = value.as_str().ok_or("Некорректный код сервера.")?;
            if code.is_empty()
                || code.len() > 128
                || !code
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            {
                return Err("Некорректный код сервера.".into());
            }
        }
        _ => return Err("Неизвестная настройка.".into()),
    }
    Ok(())
}

pub(crate) fn load_settings(app: &AppHandle) -> Value {
    let mut settings = default_settings();
    let dir = match app.path().app_data_dir() {
        Ok(dir) => dir,
        Err(_) => return settings,
    };
    let path = dir.join("settings.json");
    if let Ok(saved) = fs::read(&path) {
        if let Ok(Value::Object(saved)) = serde_json::from_slice::<Value>(&saved) {
            for (key, val) in saved {
                // Ignore stale, invalid and unsupported settings during migration.
                if validate_setting(&key, &val).is_ok() {
                    settings[&key] = val;
                }
            }
        }
    }
    settings
}

#[tauri::command]
pub(crate) fn get_settings(app: AppHandle) -> Value {
    load_settings(&app)
}

#[tauri::command]
pub(crate) async fn save_setting(app: AppHandle, key: String, value: Value) -> Result<(), String> {
    validate_setting(&key, &value)?;
    let _guard = SETTINGS_LOCK.lock().await;
    let dir: PathBuf = app.path().app_data_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("settings.json");
    let tmp = dir.join(format!("settings.{}.tmp", Uuid::new_v4()));
    let mut settings = load_settings(&app);
    settings[&key] = value;
    let serialized = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
    fs::write(&tmp, serialized).map_err(|e| e.to_string())?;
    if let Err(error) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(tmp);
        return Err(format!("Не удалось сохранить настройки: {error}"));
    }
    Ok(())
}

/// Catalog for the split-tunneling picker. Reading the registry and the
/// program folders is blocking work, so it never runs on the UI thread.
#[tauri::command]
pub(crate) async fn list_installed_apps() -> Vec<crate::installed_apps::InstalledApp> {
    tauri::async_runtime::spawn_blocking(crate::installed_apps::collect_installed_apps)
        .await
        .unwrap_or_default()
}
