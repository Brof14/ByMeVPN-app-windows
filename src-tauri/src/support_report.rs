//! Builds the redacted report a user can send to support.
//!
//! The report has to explain a slow connect or a dropped tunnel without the
//! user reading logs and without leaking a key, a token, a server address or
//! a file path. It carries counts, states and timings only.

use serde_json::Value;
use tauri::{command, AppHandle};

/// Fields the window may contribute. Anything else is ignored, so a future
/// screen cannot turn this command into a way to copy arbitrary data out.
const UI_FIELDS: [&str; 9] = [
    "connect_ms",
    "last_connect_ms",
    "drops",
    "recoveries",
    "last_proof",
    "server",
    "protocol",
    "attempts",
    "uptime_seconds",
];

/// A plain-text report for the support screen.
#[command]
pub async fn vpn_support_report(app: AppHandle, ui: Option<Value>) -> Result<String, String> {
    let mut lines = Vec::new();
    lines.push(format!("ByMeVPN {}", env!("CARGO_PKG_VERSION")));
    lines.push(format!(
        "Windows: {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    lines.push(String::new());
    lines.push("Состояние службы:".to_string());
    let health = tauri::async_runtime::spawn_blocking(crate::service_health::probe)
        .await
        .map_err(|_| "Не удалось проверить службу защиты.".to_string())?;
    lines.push(format!("- состояние: {:?}", health.state));
    lines.push(format!("- версия службы: {:?}", health.service_version));
    lines.push(format!("- компоненты VPN: {}", health.engine_ready));
    lines.push(String::new());
    lines.push("Настройки:".to_string());
    let settings = crate::service::load_settings(&app);
    for key in [
        "autoReconnect",
        "bypassRu",
        "splitTunneling",
        "killSwitch",
        "dnsMode",
        "adBlock",
    ] {
        if let Some(value) = settings.get(key) {
            lines.push(format!("- {key}: {value}"));
        }
    }
    if let Some(ui) = ui {
        let mut rows = Vec::new();
        for key in UI_FIELDS {
            if let Some(value) = ui.get(key) {
                let text = sanitize(&value.to_string());
                if !text.is_empty() {
                    rows.push(format!("- {key}: {text}"));
                }
            }
        }
        if !rows.is_empty() {
            lines.push(String::new());
            lines.push("Из окна приложения:".to_string());
            lines.extend(rows);
        }
    }
    lines.push(String::new());
    lines.push("Отчёт службы:".to_string());
    match crate::vpn_engine::diagnostics().await {
        Ok(report) => lines.push(report),
        Err(error) => lines.push(format!("- недоступен: {error}")),
    }
    Ok(lines.join("\n"))
}

/// Keeps one report line short and free of control characters.
fn sanitize(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control())
        .take(160)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_values_stay_on_one_line() {
        assert_eq!(sanitize("a\nb\tc"), "abc");
        assert_eq!(sanitize("ok"), "ok");
        assert_eq!(sanitize(&"x".repeat(400)).len(), 160);
    }
}
