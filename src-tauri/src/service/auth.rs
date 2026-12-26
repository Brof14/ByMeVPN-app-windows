use super::*;

#[tauri::command]
pub(crate) async fn telegram_create_session(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TelegramSessionInit, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let res = request(
        &app,
        Method::POST,
        "/auth/telegram/create-session",
        None,
        false,
        false,
    )
    .await?;
    let token = res
        .get("session_token")
        .and_then(Value::as_str)
        .ok_or("Сервер не вернул токен сессии Telegram.")?;
    let bot_url = res
        .get("bot_url")
        .and_then(Value::as_str)
        .ok_or("Сервер не вернул ссылку на бота.")?;
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    *state.telegram_ticket.lock().map_err(|e| e.to_string())? =
        Some((token.to_string(), generation));
    Ok(TelegramSessionInit {
        session_token: token.to_string(),
        bot_url: bot_url.to_string(),
    })
}

/// Invalidate only the ticket being cancelled: a late IPC call must not
/// revoke a newer Telegram login attempt.
#[tauri::command]
pub(crate) fn telegram_cancel_session(
    state: State<'_, AppState>,
    session_token: String,
) -> Result<(), String> {
    let mut ticket = state.telegram_ticket.lock().map_err(|e| e.to_string())?;
    if ticket
        .as_ref()
        .is_some_and(|(token, _)| token == &session_token)
    {
        *ticket = None;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn telegram_check_session(
    app: AppHandle,
    state: State<'_, AppState>,
    session_token: String,
) -> Result<TelegramCheckResult, String> {
    let token = session_token.trim();
    if token.len() > 256 || token.is_empty() {
        return Err("Некорректный токен Telegram.".into());
    }
    let generation = {
        let current = state.telegram_ticket.lock().map_err(|e| e.to_string())?;
        current
            .as_ref()
            .filter(|(saved, _)| saved == token)
            .map(|(_, generation)| *generation)
            .ok_or("Этот сеанс Telegram уже отменён.")?
    };
    // Never put one-time tickets in a URL, including on server errors.
    // Android uses the same POST-only contract.
    let res = request(
        &app,
        Method::POST,
        "/auth/telegram/check-session",
        Some(json!({"token": token})),
        false,
        false,
    )
    .await?;
    let status = res
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("pending");
    if matches!(status, "authenticated" | "approved" | "success") {
        let access_token = res
            .get("access_token")
            .or_else(|| res.get("access"))
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .ok_or("Telegram не вернул токен доступа.")?;
        let mut user: UserProfile = serde_json::from_value(
            res.get("user")
                .cloned()
                .ok_or("Telegram не вернул профиль пользователя.")?,
        )
        .map_err(|_| "Некорректный профиль Telegram.".to_string())?;
        if user.id.is_null() || user.id.as_str().is_some_and(|id| id.trim().is_empty()) {
            return Err("Telegram не подтвердил ID пользователя.".into());
        }
        if user.name.trim().is_empty() {
            user.name = "Пользователь Telegram".into();
        }
        let subscription: Option<Subscription> = res
            .get("subscription")
            .and_then(|value| serde_json::from_value(normalized_subscription_value(value)).ok());
        let refresh_token = res
            .get("refresh_token")
            .or_else(|| res.get("refresh"))
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("ref_{access_token}"));
        // Check cancellation while the HTTP request was in flight. Keep the
        // ticket lock through credential persistence and avoid fake profiles.
        let _guard = REFRESH_LOCK.lock().await;
        let mut ticket = state.telegram_ticket.lock().map_err(|e| e.to_string())?;
        if !ticket.as_ref().is_some_and(|(saved, ticket_generation)| {
            saved == token && *ticket_generation == generation
        }) {
            return Err("Вход через Telegram отменён.".into());
        }
        require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
        // Telegram may switch the active account. Invalidate any previous
        // identity's invoice before saving the new signed-in credentials.
        AUTH_GENERATION.fetch_add(1, Ordering::SeqCst);
        clear_pending_payment();
        if let Err(err) = save_secret(REFRESH_KEY, &refresh_token)
            .and_then(|_| save_secret(ACCESS_KEY, access_token))
        {
            clear_secrets();
            clear_profile_cache(&app);
            return Err(err);
        }
        *ticket = None;
        clear_telegram_session();
        let auth = AuthResult { user, subscription };
        save_profile_cache(&app, &auth);
        return Ok(TelegramCheckResult {
            status: "approved".into(),
            auth: Some(auth),
        });
    }
    Ok(TelegramCheckResult {
        status: status.to_string(),
        auth: None,
    })
}

#[tauri::command]
pub(crate) async fn auth_request_email_code(
    app: AppHandle,
    email: String,
    name: Option<String>,
) -> Result<(), String> {
    let normalized_email = email.trim().to_lowercase();
    if normalized_email.is_empty()
        || normalized_email.len() > 254
        || !normalized_email.contains('@')
        || normalized_email.chars().any(char::is_whitespace)
    {
        return Err("Введите корректный email.".into());
    }
    let display_name = name
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| {
            normalized_email
                .split('@')
                .next()
                .unwrap_or("User")
                .to_string()
        });
    let id = install_id(&app)?;
    let value = request(
        &app,
        Method::POST,
        "/auth/email/request-code",
        Some(json!({
            "email": normalized_email,
            "name": display_name,
            "install_id": id
        })),
        false,
        false,
    )
    .await?;
    if value.get("status").and_then(Value::as_str) != Some("accepted") {
        return Err("Сервер не подтвердил отправку кода.".into());
    }
    Ok(())
}

pub(super) fn validate_email_code(code: &str) -> Result<(), String> {
    if code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit()) {
        Ok(())
    } else {
        Err("Введите шестизначный код из письма.".into())
    }
}

#[tauri::command]
pub(crate) async fn auth_verify_email_code(
    app: AppHandle,
    email: String,
    code: String,
) -> Result<AuthResult, String> {
    let normalized_email = email.trim();
    validate_email_code(&code)?;
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let value = request(
        &app,
        Method::POST,
        "/auth/email/verify-code",
        Some(json!({"email": normalized_email, "code": code})),
        false,
        false,
    )
    .await?;
    store_auth(value, generation).await
}

#[tauri::command]
pub(crate) async fn auth_resend_email_code(app: AppHandle, email: String) -> Result<(), String> {
    let normalized_email = email.trim();
    if normalized_email.is_empty() || normalized_email.len() > 254 {
        return Err("Введите корректный email.".into());
    }
    let value = request(
        &app,
        Method::POST,
        "/auth/email/resend-code",
        Some(json!({"email": normalized_email})),
        false,
        false,
    )
    .await?;
    if value.get("status").and_then(Value::as_str) != Some("accepted") {
        return Err("Сервер не подтвердил повторную отправку кода.".into());
    }
    Ok(())
}

/// One local shutdown path for manual disconnect, logout and cleanup retries.
/// It only removes routes and DNS settings owned by the ByMeVPN adapter.
pub(super) async fn stop_tunnel_and_restore_network(state: &AppState) -> Result<(), String> {
    let tracked = state
        .tunnel
        .lock()
        .map(|mut lock| lock.take().is_some())
        .unwrap_or(false);
    if !tracked {
        // Nothing the app knows about, but the service may still be running a
        // tunnel after an app crash. Stopping an idle engine is a no-op.
        let _ = crate::vpn_engine::request(bymevpn_service::protocol::Command::TunnelStop).await;
        return Ok(());
    }
    // The service stops the core, restores routes and DNS and only then
    // releases the kill switch, in that order. A failure keeps the recovery
    // flag set so the next connect retries the restore instead of leaving the
    // machine half-configured.
    if let Err(error) =
        crate::vpn_engine::request(bymevpn_service::protocol::Command::TunnelStop).await
    {
        if let Ok(mut required) = state.network_recovery_required.lock() {
            *required = true;
        }
        return Err(error);
    }
    if let Ok(mut required) = state.network_recovery_required.lock() {
        *required = false;
    }
    Ok(())
}

#[tauri::command]
pub(crate) async fn auth_logout(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let _connection_guard = state.connection_gate.lock().await;
    let generation = {
        let _guard = REFRESH_LOCK.lock().await;
        AUTH_GENERATION.load(Ordering::SeqCst)
    };
    // Even when local cleanup fails, revoke the backend session. Keep local
    // credentials until cleanup succeeds so the user can retry the operation.
    let cleanup = stop_tunnel_and_restore_network(&state).await;
    let _ = request_in_session(
        &app,
        Method::DELETE,
        "/vpn/session",
        None,
        true,
        false,
        Some(generation),
    )
    .await;
    cleanup?;
    let _ = request_in_session(
        &app,
        Method::POST,
        "/auth/logout",
        Some(json!({})),
        true,
        false,
        Some(generation),
    )
    .await;
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    clear_secrets();
    clear_profile_cache(&app);
    *state.telegram_ticket.lock().map_err(|e| e.to_string())? = None;
    Ok(())
}

#[tauri::command]
pub(crate) async fn auth_session_generation() -> Result<u64, String> {
    let _guard = REFRESH_LOCK.lock().await;
    read_secret(ACCESS_KEY).ok_or("Сначала войдите в ByMeVPN.")?;
    Ok(AUTH_GENERATION.load(Ordering::SeqCst))
}

#[tauri::command]
pub(crate) async fn auth_delete_account(
    app: AppHandle,
    state: State<'_, AppState>,
    generation: u64,
) -> Result<(), String> {
    // Stop and restore this app's tunnel before deleting the account. If the
    // backend refuses deletion, the account remains signed in and can retry.
    let _connection = state.connection_gate.lock().await;
    {
        let _guard = REFRESH_LOCK.lock().await;
        require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    }
    stop_tunnel_and_restore_network(&state).await?;
    let result = request_in_session(
        &app,
        Method::DELETE,
        "/me",
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    if result.get("status").and_then(Value::as_str) != Some("deleted")
        || result.get("access_revoked").and_then(Value::as_bool) != Some(true)
        || result
            .get("recurring_charges_disabled")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(
            "Удаление не подтверждено сервером. Попробуйте войти снова или обратитесь в поддержку."
                .into(),
        );
    }
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    clear_telegram_session();
    clear_secrets();
    clear_profile_cache(&app);
    Ok(())
}

pub(super) fn device_is_current(object: &serde_json::Map<String, Value>, install_id: &str) -> bool {
    object
        .get("is_current")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            object
                .get("install_id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == install_id)
        })
}

async fn snapshot(app: &AppHandle, include_devices: bool) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    // The profile, subscription and devices are independent reads. Running
    // them together keeps startup at one network round trip instead of three
    // sequential ones.
    let me_fut = request_in_session(
        app,
        Method::GET,
        "/me",
        None,
        true,
        false,
        Some(generation),
    );
    let sub_fut = request_in_session(
        app,
        Method::GET,
        "/subscription/status",
        None,
        true,
        false,
        Some(generation),
    );
    let devices_fut = async move {
        if include_devices {
            request_in_session(
                app,
                Method::GET,
                "/devices",
                None,
                true,
                false,
                Some(generation),
            )
            .await
            .ok()
        } else {
            None
        }
    };
    let (me, sub, devices) = tokio::join!(me_fut, sub_fut, devices_fut);
    let me = me?;
    // An outage in the subscription panel must not look like invalid login.
    // Unknown is different from "none" and must not trigger a purchase prompt.
    let sub = sub.unwrap_or_else(|_| {
        json!({
            "status": "unknown",
            "plan_name": "Не удалось проверить подписку",
            "trial_available": false
        })
    });
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    let user_value = me.get("user").unwrap_or(&me);
    let user: UserProfile = serde_json::from_value(user_value.clone())
        .map_err(|e| format!("Некорректный профиль: {e}"))?;
    let subscription = normalized_subscription_value(sub.get("subscription").unwrap_or(&sub));
    let parsed_subscription: Option<Subscription> =
        serde_json::from_value(subscription.clone()).ok();
    save_profile_cache(
        app,
        &AuthResult {
            user: user.clone(),
            subscription: parsed_subscription,
        },
    );
    let current_install_id = install_id(app)?;
    let mut device_list = devices
        .as_ref()
        .and_then(|response| response.get("devices"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for device in &mut device_list {
        if let Some(object) = device.as_object_mut() {
            // 3x-ui identifies the current device through X-HWID on the
            // backend. Preserve its canonical boolean, not a fabricated
            // comparison with an install_id that the API never returns.
            let current = device_is_current(object, &current_install_id);
            object.insert("is_current".into(), json!(current));
        }
    }
    Ok(
        json!({"user":user,"subscription":subscription,"devices":device_list,
        "devices_supported": devices.is_some()}),
    )
}

#[tauri::command]
pub(crate) async fn restore_session(app: AppHandle) -> Result<Option<AuthResult>, String> {
    // A saved profile paints the window immediately. The background account
    // snapshot then verifies the tokens and updates or ends the session.
    if read_secret(ACCESS_KEY).is_some() {
        if let Some(cached) = read_profile_cache(&app) {
            return Ok(Some(cached));
        }
    }
    {
        let _guard = REFRESH_LOCK.lock().await;
        if read_secret(ACCESS_KEY).is_none() {
            // Legacy URL import never issued API credentials. Do not restore it as a
            // misleading authenticated user with a fictitious active subscription.
            clear_telegram_session();
            if read_secret(REFRESH_KEY).is_none() {
                return Ok(None);
            }
            match refresh(&app, &http(&app)?).await {
                Ok(()) => {}
                Err(RefreshError::InvalidSession) => {
                    clear_secrets();
                    clear_profile_cache(&app);
                    return Ok(None);
                }
                Err(RefreshError::Unavailable(message)) => return Err(message),
            }
        }
    }
    let data = match snapshot(&app, false).await {
        Ok(data) => data,
        Err(error) => {
            // The server explicitly rejected the session and the tokens were
            // cleared: this is a real sign-out, not a temporary outage.
            if read_secret(ACCESS_KEY).is_none() && read_secret(REFRESH_KEY).is_none() {
                clear_profile_cache(&app);
                return Ok(None);
            }
            return Err(error);
        }
    };
    let user: UserProfile = serde_json::from_value(data["user"].clone())
        .map_err(|e| format!("Некорректный профиль: {e}"))?;
    let subscription =
        serde_json::from_value(normalized_subscription_value(&data["subscription"])).ok();
    let auth = AuthResult { user, subscription };
    save_profile_cache(&app, &auth);
    Ok(Some(auth))
}

#[tauri::command]
pub(crate) async fn account_snapshot(app: AppHandle) -> Result<Value, String> {
    snapshot(&app, true).await
}
