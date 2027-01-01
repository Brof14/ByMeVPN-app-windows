use super::*;

pub fn load_settings(app: &AppHandle) -> Value {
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
pub fn get_settings(app: AppHandle) -> Value {
    load_settings(&app)
}

#[tauri::command]
pub async fn save_setting(app: AppHandle, key: String, value: Value) -> Result<(), String> {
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
pub async fn list_installed_apps() -> Vec<crate::installed_apps::InstalledApp> {
    tauri::async_runtime::spawn_blocking(crate::installed_apps::collect_installed_apps)
        .await
        .unwrap_or_default()
}
