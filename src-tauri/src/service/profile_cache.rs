//! Local account snapshot for instant startup.
//!
//! The window paints the signed-in shell from this file immediately, then
//! verifies the session with the API in the background. No token or secret is
//! stored here; tokens stay in Windows Credential Manager.

use std::fs;
use std::path::PathBuf;

use tauri::{AppHandle, Manager};

use super::AuthResult;

fn cache_path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_data_dir()
        .ok()
        .map(|dir| dir.join("session-profile.json"))
}

pub fn save(app: &AppHandle, auth: &AuthResult) {
    let Some(path) = cache_path(app) else {
        return;
    };
    let Ok(bytes) = serde_json::to_vec(auth) else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, bytes);
}

pub fn read(app: &AppHandle) -> Option<AuthResult> {
    let bytes = fs::read(cache_path(app)?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn clear(app: &AppHandle) {
    if let Some(path) = cache_path(app) {
        let _ = fs::remove_file(path);
    }
}
