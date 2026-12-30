use serde_json::{json, Value};

pub(crate) fn default_settings() -> Value {
    json!({
        "autoStart": false,
        "autoConnect": false,
        "autoReconnect": true,
        "stayConnectedInBackground": true,
        "bypassRu": true,
        "splitTunneling": false,
        "splitTunnelingApps": [],
        // Ads are blocked on every profile and in every country unless the
        // user turns the switch off to open a referral or cashback link.
        "adBlock": "recommended",
        "dnsMode": "cloudflare",
        "killSwitch": false,
        "language": "system",
        "backgroundUpdates": true,
        "selectedServerCode": "auto",
        // Server codes the user starred. Order is not kept: the list is a set.
        "favoriteServers": []
    })
}

pub(crate) fn validate_setting(key: &str, value: &Value) -> Result<(), String> {
    match key {
        "autoStart" | "autoConnect" | "autoReconnect" | "backgroundUpdates" | "bypassRu"
        | "splitTunneling" | "killSwitch" => {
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
        "favoriteServers" => {
            let codes = value
                .as_array()
                .ok_or("Список избранных серверов имеет неверный формат.")?;
            if codes.len() > 32 {
                return Err("Слишком много избранных серверов.".into());
            }
            for code in codes {
                let code = code
                    .as_str()
                    .ok_or("Некорректный код сервера в избранном.")?;
                if code.is_empty()
                    || code.len() > 128
                    || !code
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                {
                    return Err("Некорректный код сервера в избранном.".into());
                }
            }
        }
        _ => return Err("Неизвестная настройка.".into()),
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use super::*;

        fn settings_are_type_safe_and_unsupported_features_stay_disabled() {
            assert!(validate_setting("bypassRu", &json!(true)).is_ok());
            assert!(validate_setting("bypassRu", &json!("true")).is_err());
            assert!(validate_setting("stayConnectedInBackground", &json!(true)).is_ok());
            assert!(validate_setting("stayConnectedInBackground", &json!("yes")).is_err());
            assert!(validate_setting("selectedServerCode", &json!("node_de-1")).is_ok());
            assert!(validate_setting("selectedServerCode", &json!("../settings")).is_err());
            assert!(validate_setting("killSwitch", &json!(true)).is_ok());
            assert!(validate_setting("killSwitch", &json!(false)).is_ok());
            assert!(validate_setting("killSwitch", &json!("true")).is_err());
            assert!(validate_setting("autoReconnect", &json!(true)).is_ok());
            assert!(validate_setting("autoReconnect", &json!(false)).is_ok());
            assert!(validate_setting("autoReconnect", &json!("true")).is_err());
            assert!(validate_setting("adBlock", &json!("unknown")).is_err());
            assert!(validate_setting("language", &json!("fr")).is_err());
            assert!(validate_setting("language", &json!("system")).is_ok());
            assert_eq!(default_settings()["language"], "system");
            assert!(validate_setting("dnsMode", &json!("adguard")).is_ok());
            assert!(validate_setting("dnsMode", &json!("fake")).is_err());
            assert_eq!(default_settings()["bypassRu"], true);
            assert_eq!(default_settings()["autoReconnect"], true);
            assert_eq!(default_settings()["stayConnectedInBackground"], true);
            assert_eq!(default_settings()["adBlock"], "recommended");
        }
}
