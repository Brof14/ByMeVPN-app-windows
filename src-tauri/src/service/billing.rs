use super::catalog::{mobile_catalog_plans, mobile_plan_duration};
use super::*;

#[tauri::command]
pub async fn get_auto_renewal(app: AppHandle) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let value = request_in_session(
        &app,
        Method::GET,
        "/mobile/v2/renewal",
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    let enabled = renewal_status(&value)?;
    let can_enable = renewal_can_enable(&value)?;
    Ok(json!({"enabled": enabled, "can_enable": can_enable, "generation": generation}))
}

#[tauri::command]
pub async fn enable_auto_renewal(app: AppHandle, generation: u64) -> Result<(), String> {
    let value = request_in_session(
        &app,
        Method::POST,
        "/mobile/v2/renewal/enable",
        Some(json!({"confirm": true})),
        true,
        false,
        Some(generation),
    )
    .await?;
    confirm_renewal_activation(&value)
}

#[tauri::command]
pub async fn cancel_auto_renewal(app: AppHandle, generation: u64) -> Result<(), String> {
    let value = request_in_session(
        &app,
        Method::POST,
        "/mobile/v2/renewal/cancel",
        Some(json!({"confirm": true})),
        true,
        false,
        Some(generation),
    )
    .await?;
    confirm_renewal_cancellation(&value)
}

pub(super) fn renewal_status(value: &Value) -> Result<bool, String> {
    value
        .get("auto_renew")
        .and_then(Value::as_bool)
        .ok_or_else(|| "Сервер не подтвердил статус автопродления.".into())
}

pub(super) fn renewal_can_enable(value: &Value) -> Result<bool, String> {
    value
        .get("can_enable")
        .and_then(Value::as_bool)
        .ok_or_else(|| "Сервер не подтвердил возможность включения автопродления.".into())
}

pub(super) fn confirm_renewal_activation(value: &Value) -> Result<(), String> {
    if value.get("enabled").and_then(Value::as_bool) != Some(true)
        || value.get("auto_renew").and_then(Value::as_bool) != Some(true)
    {
        return Err("Сервер не подтвердил включение автопродления. Обновите статус.".into());
    }
    Ok(())
}

pub(super) fn confirm_renewal_cancellation(value: &Value) -> Result<(), String> {
    if value.get("cancelled").and_then(Value::as_bool) != Some(true)
        || value.get("auto_renew").and_then(Value::as_bool) != Some(false)
        || value.get("paid_access_preserved").and_then(Value::as_bool) != Some(true)
    {
        return Err("Сервер не подтвердил отключение автопродления. Обновите статус.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn create_payment(
    app: AppHandle,
    plan_code: String,
    devices: Option<i64>,
    amount_rub: Option<i64>,
    days: Option<i64>,
    request_id: Option<String>,
) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let dev = devices.unwrap_or(2);
    if !matches!(dev, 2 | 5 | 10) {
        return Err("Недопустимое количество устройств.".into());
    }
    let canonical_days = mobile_plan_duration(&plan_code, dev)
        .ok_or("Неизвестный тариф Android V2 для выбранного числа устройств.")?;
    let submitted_days = days
        .filter(|days| *days > 0)
        .ok_or("Не загружен срок тарифа.")?;
    let submitted_price = amount_rub
        .filter(|price| *price > 0)
        .ok_or("Не загружена цена тарифа.")?;
    if submitted_days != canonical_days {
        return Err("Срок тарифа не соответствует проверенному каталогу.".into());
    }
    let request_id = request_id.unwrap_or_else(|| format!("req_{}", Uuid::new_v4().simple()));
    if request_id.len() < 8
        || request_id.len() > 128
        || !request_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Некорректный идентификатор платежа.".into());
    }

    // Revalidate server-owned price, duration, tier and checkout capability.
    // A stale or tampered desktop UI must never initiate an unknown payment.
    let catalog = request_in_session(
        &app,
        Method::GET,
        &format!("/mobile/v2/plans?devices={dev}"),
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    let matching = mobile_catalog_plans(&catalog, dev)
        .into_iter()
        .find(|p| p.get("code").and_then(Value::as_str) == Some(plan_code.as_str()));
    let plan = matching.ok_or("Выбранный тариф больше не доступен. Обновите список тарифов.")?;
    if plan.get("price_rub").and_then(Value::as_i64) != Some(submitted_price)
        || plan.get("days").and_then(Value::as_i64) != Some(submitted_days)
    {
        return Err("Цена или срок тарифа изменились. Обновите тарифы перед оплатой.".into());
    }
    if plan.get("purchase_enabled").and_then(Value::as_bool) != Some(true) {
        return Err("Сервер временно отключил оплату этого тарифа.".into());
    }

    // New Android contract: send ONLY the canonical SKU and an idempotency
    // key; the backend, not the desktop client, owns the checkout terms.
    let result = request_in_session(
        &app,
        Method::POST,
        "/mobile/v2/payment/create",
        Some(json!({
            "plan_code": plan_code,
            "provider": "yookassa",
            "request_id": request_id
        })),
        true,
        false,
        Some(generation),
    )
    .await?;
    let invoice = result
        .get("invoice_id")
        .and_then(Value::as_str)
        .ok_or("Сервер оплаты не вернул идентификатор счёта.")?;
    if invoice.is_empty()
        || invoice.len() > 128
        || !invoice
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Сервер оплаты вернул некорректный номер счёта.".into());
    }
    let payment_url = result
        .get("payment_url")
        .or_else(|| result.get("confirmation_url"))
        .and_then(Value::as_str)
        .ok_or("Сервер не вернул ссылку на оплату.")?;
    if !payment_url_is_allowed(payment_url) {
        return Err("Ссылка оплаты не принадлежит проверенному провайдеру.".into());
    }
    if result
        .get("provider")
        .and_then(Value::as_str)
        .is_some_and(|provider| provider != "yookassa")
    {
        return Err("Сервер вернул неожиданного платёжного провайдера.".into());
    }
    let pending = json!({
        "plan_code":plan_code, "devices":dev, "price_rub":submitted_price,
        "days":submitted_days, "invoice_id":invoice, "payment_url":payment_url,
        "request_id":request_id
    });
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    save_secret(PENDING_PAYMENT_KEY, &pending.to_string())?;
    Ok(result)
}

pub(super) fn payment_url_is_allowed(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or_default();
    parsed.scheme() == "https"
        && (host == "yookassa.ru"
            || host.ends_with(".yookassa.ru")
            || host == "yoomoney.ru"
            || host.ends_with(".yoomoney.ru")
            || host == "nspk.ru"
            || host.ends_with(".nspk.ru"))
        && parsed.port().is_none_or(|port| port == 443)
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

/// Query invoice-specific fulfillment; an active prior subscription does not
/// prove that this invoice was paid.
#[tauri::command]
pub async fn check_payment(app: AppHandle, invoice_id: String) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    if invoice_id.is_empty()
        || invoice_id.len() > 128
        || !invoice_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Некорректный номер счёта.".into());
    }
    let result = request_in_session(
        &app,
        Method::GET,
        &format!("/mobile/v2/payment/check?invoice_id={invoice_id}&provider=yookassa"),
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    let paid = matches!(
        result.get("status").and_then(Value::as_str),
        Some("succeeded" | "paid" | "completed")
    ) && result.get("is_active").and_then(Value::as_bool) == Some(true);
    let failed = matches!(
        result.get("status").and_then(Value::as_str),
        Some("failed" | "canceled" | "cancelled" | "expired")
    );
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    if (paid || failed)
        && get_pending_payment()
            .as_ref()
            .and_then(|p| p.get("invoice_id"))
            .and_then(Value::as_str)
            == Some(invoice_id.as_str())
    {
        clear_pending_payment();
    }
    Ok(result)
}

fn valid_request_id(request_id: &str) -> bool {
    (8..=128).contains(&request_id.len())
        && request_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// Android 0.0.16+: the introductory offer is 7 days for 10 RUB through
/// in-app YooKassa checkout. The server owns the price and renewal terms.
#[tauri::command]
pub async fn get_trial_offer(app: AppHandle) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let value = request_in_session(
        &app,
        Method::GET,
        "/mobile/v2/plans?devices=2",
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    let available = value
        .get("trial")
        .and_then(|trial| trial.get("available"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let purchase_enabled = value
        .get("purchase_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(json!({
        "checkout_enabled": available && purchase_enabled,
        "available": available
    }))
}

#[tauri::command]
pub async fn create_paid_trial(
    app: AppHandle,
    auto_renew_consent: bool,
    request_id: Option<String>,
) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let request_id = request_id.unwrap_or_else(|| format!("req_{}", Uuid::new_v4().simple()));
    if !valid_request_id(&request_id) {
        return Err("Некорректный идентификатор платежа.".into());
    }
    let result = request_in_session(
        &app,
        Method::POST,
        "/mobile/v2/trial/payment/create",
        Some(json!({
            "request_id": request_id,
            "provider": "yookassa",
            "auto_renew_consent": auto_renew_consent
        })),
        true,
        false,
        Some(generation),
    )
    .await?;
    let invoice = result
        .get("invoice_id")
        .and_then(Value::as_str)
        .ok_or("Сервер не вернул номер платежа. Оплата не запускалась.")?;
    if invoice.is_empty()
        || invoice.len() > 128
        || !invoice
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Сервер не вернул номер платежа. Оплата не запускалась.".into());
    }
    let payment_url = result
        .get("payment_url")
        .and_then(Value::as_str)
        .ok_or("Сервер не вернул ссылку на оплату.")?;
    if !payment_url_is_allowed(payment_url) {
        return Err("Ссылка оплаты не принадлежит проверенному провайдеру.".into());
    }
    let pending = json!({
        "plan_code": "paid_trial", "devices": 2, "price_rub": 10, "days": 7,
        "invoice_id": invoice, "payment_url": payment_url, "request_id": request_id,
        "provider": "yookassa"
    });
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    save_secret(PENDING_PAYMENT_KEY, &pending.to_string())?;
    Ok(json!({
        "invoice_id": invoice,
        "payment_url": payment_url,
        "provider": result.get("provider").and_then(Value::as_str).unwrap_or("yookassa"),
        "claim_id": result.get("claim_id").and_then(Value::as_str).unwrap_or(""),
        "status": result.get("status").and_then(Value::as_str).unwrap_or("pending"),
        "auto_renew": result.get("auto_renew").and_then(Value::as_bool).unwrap_or(false)
    }))
}

/// Allowlist traffic packages: 10/20/50/100 GB, bought directly via YooKassa.
#[tauri::command]
pub async fn get_whitelist_packages(app: AppHandle) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let value = request_in_session(
        &app,
        Method::GET,
        "/mobile/v2/whitelist/packages",
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    let packages: Vec<Value> = value
        .get("packages")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let gb = item.get("package_gb").and_then(Value::as_i64)?;
                    let price = item.get("price_rub").and_then(Value::as_i64)?;
                    if matches!(gb, 10 | 20 | 50 | 100) && price > 0 {
                        Some(json!({"package_gb": gb, "price_rub": price}))
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(json!({
        "purchase_enabled": value.get("purchase_enabled").and_then(Value::as_bool).unwrap_or(false),
        "packages": packages
    }))
}

#[tauri::command]
pub async fn create_whitelist_payment(
    app: AppHandle,
    package_gb: i64,
    request_id: Option<String>,
) -> Result<Value, String> {
    if !matches!(package_gb, 10 | 20 | 50 | 100) {
        return Err("Неизвестный пакет трафика.".into());
    }
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let request_id = request_id.unwrap_or_else(|| format!("req_{}", Uuid::new_v4().simple()));
    if !valid_request_id(&request_id) {
        return Err("Некорректный идентификатор платежа.".into());
    }
    let result = request_in_session(
        &app,
        Method::POST,
        "/mobile/v2/whitelist/payment/create",
        Some(json!({
            "package_gb": package_gb,
            "request_id": request_id,
            "provider": "yookassa"
        })),
        true,
        false,
        Some(generation),
    )
    .await?;
    let payment_url = result
        .get("payment_url")
        .and_then(Value::as_str)
        .ok_or("Сервер не вернул ссылку на оплату.")?;
    if !payment_url_is_allowed(payment_url) {
        return Err("Ссылка оплаты не принадлежит проверенному провайдеру.".into());
    }
    let order_id = result
        .get("order_id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if order_id.is_empty()
        || order_id.len() > 64
        || !order_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Сервер не вернул номер заказа.".into());
    }
    Ok(json!({
        "order_id": order_id,
        "invoice_id": result.get("invoice_id").and_then(Value::as_str).unwrap_or(""),
        "payment_url": payment_url,
        "provider": result.get("provider").and_then(Value::as_str).unwrap_or("yookassa"),
        "package_gb": result.get("package_gb").and_then(Value::as_i64).unwrap_or(package_gb),
        "price_rub": result.get("price_rub").and_then(Value::as_i64).unwrap_or(0),
        "status": result.get("status").and_then(Value::as_str).unwrap_or("pending")
    }))
}

#[tauri::command]
pub async fn check_whitelist_payment(app: AppHandle, order_id: String) -> Result<Value, String> {
    if !(16..=64).contains(&order_id.len())
        || !order_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Некорректный номер заказа.".into());
    }
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let result = request_in_session(
        &app,
        Method::GET,
        &format!("/mobile/v2/whitelist/payment/check?order_id={order_id}"),
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    Ok(json!({
        "status": result.get("status").and_then(Value::as_str).unwrap_or("pending"),
        "package_gb": result.get("package_gb").and_then(Value::as_i64).unwrap_or(0),
        "price_rub": result.get("price_rub").and_then(Value::as_i64).unwrap_or(0),
        "subscription_url": result.get("subscription_url").and_then(Value::as_str)
    }))
}
