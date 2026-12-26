use super::auth::{device_is_current, validate_email_code};
use super::billing::{
    confirm_renewal_activation, confirm_renewal_cancellation, renewal_can_enable, renewal_status,
};
use super::catalog::{mobile_catalog_plans, mobile_plan_duration, server_array};
use super::desktop::support_mailto;
use super::settings::{default_settings, validate_setting};
use super::*;

#[test]
fn email_otp_requires_six_ascii_digits() {
    assert!(validate_email_code("012345").is_ok());
    assert!(validate_email_code("000000").is_ok());
    assert!(validate_email_code("12345").is_err());
    assert!(validate_email_code("1234567").is_err());
    assert!(validate_email_code("12a456").is_err());
    assert!(validate_email_code("１２３４５６").is_err());
}

#[test]
fn renewal_changes_are_accepted_only_with_explicit_server_confirmation() {
    assert_eq!(renewal_status(&json!({"auto_renew": true})).unwrap(), true);
    assert!(renewal_status(&json!({"auto_renew": "false"})).is_err());
    assert!(renewal_can_enable(&json!({"can_enable": true})).unwrap());
    assert!(!renewal_can_enable(&json!({"can_enable": false})).unwrap());
    assert!(renewal_can_enable(&json!({"can_enable": 1})).is_err());
    assert!(confirm_renewal_activation(&json!({"enabled": true, "auto_renew": true})).is_ok());
    assert!(confirm_renewal_activation(&json!({"enabled": true, "auto_renew": false})).is_err());
    assert!(confirm_renewal_cancellation(
        &json!({"cancelled": true, "auto_renew": false, "paid_access_preserved": true})
    )
    .is_ok());
    assert!(
        confirm_renewal_cancellation(&json!({"cancelled": true, "auto_renew": false})).is_err()
    );
}

#[test]
fn support_email_subject_matches_selected_language() {
    assert_eq!(
            support_mailto(true),
            "mailto:support@bymevpn.com?subject=%D0%9F%D0%BE%D0%B4%D0%B4%D0%B5%D1%80%D0%B6%D0%BA%D0%B0%20ByMeVPN"
        );
    assert_eq!(
        support_mailto(false),
        "mailto:support@bymevpn.com?subject=ByMeVPN%20support"
    );
}

#[test]
fn protected_retry_rejects_a_changed_account_session() {
    assert!(require_same_session(7, 7).is_ok());
    assert!(require_same_session(7, 8).is_err());
}

#[test]
fn server_catalog_accepts_android_and_backend_response_envelopes() {
    assert_eq!(
        server_array(&json!({"servers":[{"node_code":"nl"}]}))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        server_array(&json!({"data":{"servers":[{"node_code":"nl"}]}}))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        server_array(&json!({"raw_array":[{"node_code":"nl"}]}))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(server_array(&json!([{"node_code":"nl"}])).unwrap().len(), 1);
    assert!(server_array(&json!({"subscription_url":null})).is_none());
}

#[test]
fn startup_cleanup_removes_only_stale_server_ping_configs() {
    let dir = std::env::temp_dir().join(format!("bymevpn-ping-cleanup-{}", Uuid::new_v4()));
    fs::create_dir_all(&dir).unwrap();
    let stale = dir.join("server-ping-old.json");
    let unrelated = dir.join("settings.json");
    let other_extension = dir.join("server-ping-old.txt");
    fs::write(&stale, "secret probe config").unwrap();
    fs::write(&unrelated, "user settings").unwrap();
    fs::write(&other_extension, "keep").unwrap();

    cleanup_stale_server_ping_configs(&dir);

    assert!(!stale.exists());
    assert!(unrelated.exists());
    assert!(other_extension.exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_missing_service_is_explained_without_internal_details() {
    // The app has no privileged fallback, so this sentence is what a user
    // sees when the service is absent or broken.
    let text = crate::vpn_engine::SERVICE_UNAVAILABLE_MESSAGE.to_string();
    assert!(text.contains("Переустановите приложение"));
    for leak in [".exe", "pipe", "\\", "0x", "service"] {
        assert!(!text.contains(leak), "{text}");
    }
}

#[test]
fn settings_are_type_safe_and_unsupported_features_stay_disabled() {
    assert!(validate_setting("bypassRu", &json!(true)).is_ok());
    assert!(validate_setting("bypassRu", &json!("true")).is_err());
    assert!(validate_setting("autoReconnect", &json!(true)).is_err());
    assert!(validate_setting("stayConnectedInBackground", &json!(true)).is_ok());
    assert!(validate_setting("stayConnectedInBackground", &json!("yes")).is_err());
    assert!(validate_setting("selectedServerCode", &json!("node_de-1")).is_ok());
    assert!(validate_setting("selectedServerCode", &json!("../settings")).is_err());
    assert!(validate_setting("killSwitch", &json!(true)).is_err());
    assert!(validate_setting("adBlock", &json!("unknown")).is_err());
    assert!(validate_setting("language", &json!("fr")).is_err());
    assert!(validate_setting("language", &json!("system")).is_ok());
    assert_eq!(default_settings()["language"], "system");
    assert!(validate_setting("dnsMode", &json!("adguard")).is_ok());
    assert!(validate_setting("dnsMode", &json!("fake")).is_err());
    assert_eq!(default_settings()["bypassRu"], true);
    assert!(default_settings().get("autoReconnect").is_none());
    assert_eq!(default_settings()["stayConnectedInBackground"], true);
    assert_eq!(default_settings()["adBlock"], "none");
}

#[test]
fn login_accepts_null_name_and_uses_email_as_display_name() {
    let auth = parse_auth(&json!({"access":"access", "refresh":"refresh", "user":{
        "id":"1", "email":"tester@example.com", "name":null
    }}))
    .unwrap();
    assert_eq!(auth.user.name, "tester");
}

#[test]
fn android_user_id_and_subscription_device_limit_are_supported() {
    let auth = parse_auth(&json!({
        "access":"access", "refresh":"refresh",
        "user":{"user_id":42, "email":"tester@example.com","name":null},
        "subscription":{"status":"active","plan_code":"12m_d5","auto_renew":true,
            "trial_unavailable_reason":"trial_already_used"}
    }))
    .unwrap();
    assert_eq!(auth.user.id, json!(42));
    let sub = auth.subscription.unwrap();
    assert_eq!(sub.max_devices, 5);
    assert_eq!(sub.auto_renew, Some(true));
    assert_eq!(
        sub.trial_unavailable_reason.as_deref(),
        Some("trial_already_used")
    );
    let invalid = normalized_subscription_value(&json!({
        "status":"active", "plan_code":"abc_d999"
    }));
    assert!(invalid.get("max_devices").is_none());
}

#[test]
fn server_device_identity_is_preserved_without_a_raw_hwid_or_install_id() {
    let confirmed = json!({"id":"42","is_current":true,"device_model":"Desktop"});
    let obj = confirmed.as_object().unwrap();
    assert!(device_is_current(obj, "local-install-uuid"));
    let others = json!({"id":"43","is_current":false,"install_id":"local-install-uuid"});
    assert!(!device_is_current(
        others.as_object().unwrap(),
        "local-install-uuid"
    ));
    let legacy = json!({"id":"44","install_id":"local-install-uuid"});
    assert!(device_is_current(
        legacy.as_object().unwrap(),
        "local-install-uuid"
    ));
    let unknown = json!({"id":"45"});
    assert!(!device_is_current(
        unknown.as_object().unwrap(),
        "local-install-uuid"
    ));
}

#[test]
fn v2_catalog_accepts_only_exact_backend_owned_skus_and_device_tiers() {
    let catalog = json!({"payment_enabled":true,"raw_array":[
        {"code":"1m_d2","devices":2,"price_rub":89,"days":30},
        {"code":"12m_d2","devices":2,"price_rub":885,"days":450,"purchase_enabled":false},
        {"code":"3m_d5","devices":5,"price_rub":396,"days":120},
        {"code":"6m_d2","devices":2,"price_rub":552,"days":180},
        {"code":"12m_d2","devices":5,"price_rub":1185,"days":450},
        {"code":"month","devices":2,"price_rub":89,"days":30},
        {"code":"3m_d2","devices":2,"price_rub":0,"days":120}
    ]});
    let found = mobile_catalog_plans(&catalog, 2);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0]["code"], "1m_d2");
    assert_eq!(found[0]["purchase_enabled"], true);
    assert_eq!(found[1]["purchase_enabled"], false);
    assert!(mobile_catalog_plans(&catalog, 10).is_empty());
    assert_eq!(mobile_catalog_plans(&catalog, 5).len(), 1);
}

#[test]
fn checkout_url_policy_rejects_untrusted_redirects_and_http() {
    assert!(payment_url_is_allowed("https://yookassa.ru/checkout/test"));
    assert!(payment_url_is_allowed(
        "https://payments.yookassa.ru/checkout/test"
    ));
    assert!(!payment_url_is_allowed("http://yookassa.ru/checkout"));
    assert!(!payment_url_is_allowed("https://yookassa.ru.attacker.net/"));
    assert!(!payment_url_is_allowed("https://evil@yookassa.ru/"));
    assert!(!payment_url_is_allowed("https://yookassa.ru:8443/checkout"));
}

#[test]
fn missing_explicit_payment_capability_disables_checkout() {
    let catalog = json!({"plans":[{"code":"3m_d5","devices":5,"price_rub":396,"days":120}]});
    let found = mobile_catalog_plans(&catalog, 5);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["purchase_enabled"], false);
    assert_eq!(mobile_plan_duration("3m_d5", 5), Some(120));
    assert_eq!(mobile_plan_duration("3m_d2", 5), None);
}

#[test]
fn refresh_only_invalidates_session_for_rejected_credentials() {
    assert!(refresh_status_invalidates_session(StatusCode::UNAUTHORIZED));
    // A temporary 403 from a proxy or rate limiter must not sign the user out.
    assert!(!refresh_status_invalidates_session(StatusCode::FORBIDDEN));
    assert!(!refresh_status_invalidates_session(
        StatusCode::INTERNAL_SERVER_ERROR
    ));
    assert!(!refresh_status_invalidates_session(
        StatusCode::TOO_MANY_REQUESTS
    ));
    assert!(!refresh_status_invalidates_session(StatusCode::BAD_REQUEST));
}
