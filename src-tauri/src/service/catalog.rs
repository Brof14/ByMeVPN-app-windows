use super::*;

pub(super) fn server_array(data: &Value) -> Option<&Vec<Value>> {
    data.as_array()
        .or_else(|| data.get("servers").and_then(Value::as_array))
        .or_else(|| {
            data.get("data")
                .and_then(|nested| nested.get("servers"))?
                .as_array()
        })
        .or_else(|| data.get("raw_array").and_then(Value::as_array))
}

fn server_ping_cache_key(node_code: &str, config: &Value) -> String {
    let serialized = serde_json::to_vec(config).unwrap_or_default();
    let mut digest = Sha256::new();
    digest.update(node_code.as_bytes());
    digest.update([0]);
    digest.update(serialized);
    format!("{:x}", digest.finalize())
}

#[tauri::command]
pub(crate) async fn get_servers(
    app: AppHandle,
    state: State<'_, AppState>,
    force_probe: Option<bool>,
) -> Result<Vec<Value>, String> {
    let data = request(&app, Method::GET, "/servers", None, true, false).await?;
    let servers = server_array(&data).ok_or("Сервер не вернул список доступных локаций.")?;
    // Catalog refreshes must not add probe traffic while a connect/disconnect
    // operation is in progress. A measured tunnel is not a reason to skip the
    // probe: the handshake below travels the same route the client will use, so
    // the list keeps answering "how far is this server" while the VPN is up.
    let should_probe = state.connection_gate.try_lock().is_ok();
    // While a tunnel is up, connect() is answered by Xray's own TCP stack, so a
    // handshake to any endpoint completes in about a millisecond and says
    // nothing about distance. Skip the probe and show the round trip that was
    // measured before the tunnel was installed.
    let active_tunnel = state.tunnel.lock().ok().and_then(|lock| {
        lock.as_ref().map(|active| {
            (
                active._node_code.clone(),
                active.cached_ping_ms,
                active.probe_port,
                active.probe_password.clone(),
            )
        })
    });
    // A user asking for a measurement gets a longer budget per server than the
    // silent refresh behind the catalogue, which must never delay the list.
    let rtt_budget = if force_probe.unwrap_or(false) {
        Duration::from_millis(1400)
    } else {
        Duration::from_millis(900)
    };
    let mut rtt_targets = Vec::new();
    let mut normalized = Vec::with_capacity(servers.len());
    for server in servers {
        let config = server.get("config").unwrap_or(server);
        let code = server
            .get("node_code")
            .or_else(|| server.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if code.is_empty() {
            continue;
        }
        let code_upper = server
            .get("country_code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        let country_fallback = match code_upper.as_str() {
            "DE" => "Германия",
            "NL" => "Нидерланды",
            "US" => "США",
            "FI" => "Финляндия",
            "SE" => "Швеция",
            "GB" => "Великобритания",
            _ => "Основной сервер",
        };
        let country_en_fallback = match code_upper.as_str() {
            "DE" => "Germany",
            "NL" => "Netherlands",
            "US" => "USA",
            "FI" => "Finland",
            "SE" => "Sweden",
            "GB" => "United Kingdom",
            _ => "Main Server",
        };
        let country = server
            .get("country")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty() && *v != "Unknown")
            .unwrap_or(country_fallback);
        let country_en = server
            .get("country_en")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(if country == country_fallback {
                country_en_fallback
            } else {
                country
            });
        let city = server
            .get("city")
            .and_then(Value::as_str)
            .filter(|v| *v != "Unknown")
            .unwrap_or("");
        let city_en = server
            .get("city_en")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(city);
        let name = server
            .get("display_name")
            .or_else(|| server.get("name"))
            .or_else(|| server.get("remark"))
            .and_then(Value::as_str)
            .unwrap_or(code);
        let name_en = server
            .get("display_name_en")
            .or_else(|| server.get("name_en"))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(country_en);
        let protocol = config
            .get("protocol")
            .and_then(Value::as_str)
            .unwrap_or("vless");
        let security = config.get("security").and_then(Value::as_str).unwrap_or("");
        // Mirror the tunnel builder's default so the transport chip is always
        // truthful even when the API config omits `network`.
        let is_hysteria_protocol =
            protocol.eq_ignore_ascii_case("hysteria2") || protocol.eq_ignore_ascii_case("hy2");
        let network = config
            .get("network")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(if is_hysteria_protocol { "udp" } else { "tcp" });
        // Use the normalized ISO-3166 alpha-2 code so newly added server
        // countries get a flag without requiring a Windows-client release.
        let flag_fallback = country_flag(&code_upper);
        let flag = server
            .get("flag")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(&flag_fallback);
        let host = config
            .get("server")
            .or_else(|| config.get("endpoint"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let port = config.get("port").and_then(Value::as_u64).unwrap_or(443);
        let supported = supports_windows_session(config);
        let valid_endpoint = !host.is_empty() && (1..=65535).contains(&port);
        // Report the network round trip to the server itself. The old
        // HTTPS-through-Xray probe started a temporary core for every row, so
        // the list stayed in "queued" for minutes and the value it produced
        // included Xray and TLS work instead of the network latency.
        if supported && valid_endpoint && active_tunnel.is_none() {
            rtt_targets.push((code.to_string(), host.clone(), port as u16));
        }
        normalized.push(json!({"code":code, "name":name, "name_en":name_en,
            "country":country, "country_en":country_en, "country_code":code_upper,
            "city":city, "city_en":city_en,
            "protocol":protocol, "security":security, "network":network,
            "ping_method": "tcp_rtt",
            "flag":flag, "supported":supported,
            "ping":0, "rtt_ms":0}));
    }
    // One TCP handshake per endpoint answers the question the list asks —
    // which server is near — without a process or a payload. The values are
    // joined back into the catalogue itself: background latency events used to
    // arrive after the rows were painted, so every server read "not tested".
    let mut latencies: HashMap<String, crate::latency::Latency> = HashMap::new();
    if should_probe && !rtt_targets.is_empty() {
        // One slot per row: a fixed cap of 12 left every server past the
        // twelfth queued behind the timeout, so its row showed no value at all.
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(rtt_targets.len().min(32)));
        let mut tasks = tokio::task::JoinSet::new();
        for (code, host, port) in rtt_targets {
            let slots = slots.clone();
            tasks.spawn(async move {
                let Ok(_permit) = slots.acquire_owned().await else {
                    return None;
                };
                crate::latency::probe(&host, port, rtt_budget)
                    .await
                    .map(|latency| (code, latency))
            });
        }
        let collect = async {
            while let Some(joined) = tasks.join_next().await {
                if let Ok(Some((code, rtt))) = joined {
                    latencies.insert(code, rtt);
                }
            }
        };
        // A filtered or rate-limited network must never hold the catalogue
        // open; unanswered rows simply stay unmeasured. The wait covers the
        // probing budget, because a median needs more than one handshake.
        let _ = tokio::time::timeout(rtt_budget + Duration::from_millis(250), collect).await;
    }
    for server in normalized.iter_mut() {
        let code = server
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if let Some(latency) = latencies.get(&code).copied() {
            // The median is the answer; the range and the failed share travel
            // with it so a jumpy connection is visible in the UI.
            server["ping"] = json!(latency.median);
            server["rtt_ms"] = json!(latency.median);
            server["rtt_min_ms"] = json!(latency.min);
            server["rtt_max_ms"] = json!(latency.max);
            server["rtt_samples"] = json!(latency.samples);
            server["rtt_loss_percent"] = json!(latency.loss_percent());
        }
    }
    // The server in use keeps the value measured while Windows still routed
    // normally, instead of a tunnel-local millisecond.
    if let Some((node_code, cached_ping, port, password)) = active_tunnel {
        if cached_ping > 0 {
            for server in normalized.iter_mut() {
                if server.get("code").and_then(Value::as_str) == Some(node_code.as_str()) {
                    server["ping"] = json!(cached_ping);
                    server["rtt_ms"] = json!(cached_ping);
                }
            }
        }
        // An explicit "check latency" tap while connected goes through the
        // tunnel's own inbound, because a direct handshake would only time the
        // local stack. It includes TLS, so it is reported as such.
        if should_probe && force_probe.unwrap_or(false) {
            if let Ok(Some(latency)) = tokio::time::timeout(
                Duration::from_millis(1800),
                crate::egress::measure_xray_server_latency(port, &password),
            )
            .await
            {
                for server in normalized.iter_mut() {
                    if server.get("code").and_then(Value::as_str) == Some(node_code.as_str()) {
                        server["ping"] = json!(latency);
                        server["rtt_ms"] = json!(latency);
                        server["ping_method"] = json!("vpn_https");
                    }
                }
            }
        }
    }
    Ok(normalized)
}

/// Android V2 sells exact, device-scoped plans (1m_d2, 3m_d5, etc.).
/// Never infer prices/durations from legacy flat catalogs or other tiers.
pub(crate) fn mobile_plan_duration(code: &str, devices: i64) -> Option<i64> {
    for (base, days) in [("1m", 30), ("3m", 120), ("6m", 240), ("12m", 450)] {
        if code == format!("{base}_d{devices}") {
            return Some(days);
        }
    }
    None
}

fn country_flag(code: &str) -> String {
    let code = if code == "UK" { "GB" } else { code };
    let mut chars = code.chars();
    let (Some(first), Some(second), None) = (chars.next(), chars.next(), chars.next()) else {
        return "🌐".to_string();
    };
    if !first.is_ascii_uppercase() || !second.is_ascii_uppercase() {
        return "🌐".to_string();
    }
    char::from_u32(0x1F1E6 + u32::from(first as u8 - b'A'))
        .unwrap()
        .to_string()
        + &char::from_u32(0x1F1E6 + u32::from(second as u8 - b'A'))
            .unwrap()
            .to_string()
}

fn confirmed_mobile_plan(plan: &Value, devices: i64, checkout_default: bool) -> Option<Value> {
    let code = plan.get("code")?.as_str()?;
    let expected_days = mobile_plan_duration(code, devices)?;
    let days = plan.get("days")?.as_i64()?;
    let price = plan.get("price_rub")?.as_i64()?;
    let tier = plan.get("devices").and_then(Value::as_i64).unwrap_or(2);
    if days != expected_days || price <= 0 || tier != devices {
        return None;
    }
    let mut verified = plan.clone();
    verified["purchase_enabled"] = json!(plan
        .get("purchase_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(checkout_default));
    verified["devices"] = json!(devices);
    Some(verified)
}

pub(crate) fn mobile_catalog_plans(catalog: &Value, devices: i64) -> Vec<Value> {
    let checkout_default = catalog
        .get("payment_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let plans = catalog
        .get("raw_array")
        .or_else(|| catalog.get("plans"))
        .and_then(Value::as_array);
    // Some backends preserve the catalog as a JSON-encoded string.
    let raw = catalog
        .get("raw")
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok());
    plans
        .cloned()
        .or(raw)
        .unwrap_or_default()
        .iter()
        .filter_map(|plan| confirmed_mobile_plan(plan, devices, checkout_default))
        .collect()
}

#[tauri::command]
pub(crate) async fn get_plans(app: AppHandle) -> Result<Vec<Value>, String> {
    // Android V2 explicitly scopes pricing to each device tier, and requires auth.
    // Each tier is independent: one unavailable tier should not hide valid offers.
    let tasks: Vec<_> = [2_i64, 5, 10]
        .into_iter()
        .map(|devices| {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let path = format!("/mobile/v2/plans?devices={devices}");
                (
                    devices,
                    request(&app, Method::GET, &path, None, true, false).await,
                )
            })
        })
        .collect();
    let mut confirmed = Vec::new();
    let mut failure = None;
    for task in tasks {
        match task.await {
            Ok((devices, Ok(body))) => confirmed.extend(mobile_catalog_plans(&body, devices)),
            Ok((_, Err(error))) => failure = Some(error),
            Err(error) => failure = Some(format!("Не удалось загрузить тарифы: {error}")),
        }
    }
    if confirmed.is_empty() {
        return Err(failure.unwrap_or_else(|| {
            "Сервер не вернул ни одного подтверждённого тарифа Android V2.".into()
        }));
    }
    Ok(confirmed)
}

#[tauri::command]
pub(crate) async fn delete_device(
    app: AppHandle,
    device_id: String,
    generation: u64,
) -> Result<(), String> {
    if device_id.is_empty()
        || device_id.len() > 80
        || !device_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Некорректный идентификатор устройства.".into());
    }
    request_in_session(
        &app,
        Method::DELETE,
        &format!("/devices/{device_id}"),
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    Ok(())
}

// Keep the legacy IPC entry point strict: Android's backend requires a
// server-issued nonce tied to the signed ID token. Never accept email/name
// fields from the untrusted WebView as Google account identity.
#[tauri::command]
pub(crate) async fn auth_google(
    app: AppHandle,
    id_token: String,
    nonce: String,
) -> Result<AuthResult, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    if id_token.len() > 16_384
        || id_token.split('.').count() != 3
        || nonce.len() < 24
        || nonce.len() > 256
    {
        return Err("Некорректный токен или одноразовый запрос входа Google.".into());
    }
    let id = install_id(&app)?;
    let result = request(
        &app,
        Method::POST,
        "/auth/google",
        Some(json!({"id_token": id_token, "nonce": nonce, "install_id": id})),
        false,
        false,
    )
    .await?;
    store_auth(result, generation).await
}

/// Windows Desktop OAuth: server nonce + native system browser with PKCE.
/// All Google tokens stay inside Rust; only the verified ByMeVPN user snapshot
/// is returned to the WebView.
#[tauri::command]
pub(crate) async fn auth_google_desktop(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AuthResult, String> {
    let _login_guard = state.google_gate.lock().await;
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let config = request(
        &app,
        Method::GET,
        "/auth/google/desktop-client",
        None,
        false,
        false,
    )
    .await?;
    let client_id = config
        .get("client_id")
        .and_then(Value::as_str)
        .ok_or("Сервер не настроил Google OAuth Desktop Client ID.")?;
    let challenge = request(
        &app,
        Method::POST,
        "/auth/google/nonce",
        Some(json!({})),
        false,
        false,
    )
    .await?;
    let nonce = challenge
        .get("nonce")
        .and_then(Value::as_str)
        .ok_or("Сервер не выдал одноразовый код Google.")?;
    let id = install_id(&app)?;
    // When configured, let the backend perform the Google token exchange
    // with the Desktop client credential in server-only environment storage.
    // The authorization code and PKCE verifier never pass into the WebView.
    if config.get("server_code_exchange").and_then(Value::as_bool) == Some(true) {
        let code = crate::google_desktop::acquire_code(client_id, nonce).await?;
        let result = request(
            &app,
            Method::POST,
            "/auth/google/desktop-exchange",
            Some(json!({
                "code": code.code,
                "code_verifier": code.code_verifier,
                "redirect_uri": code.redirect_uri,
                "nonce": nonce,
                "install_id": id,
            })),
            false,
            false,
        )
        .await?;
        store_auth(result, generation).await
    } else {
        // Existing deployments that have not configured server exchange
        // retain the original PKCE flow and clear provider error codes.
        let token = crate::google_desktop::acquire_id_token(client_id, nonce).await?;
        let result = request(
            &app,
            Method::POST,
            "/auth/google",
            Some(json!({"id_token": token, "nonce": nonce, "install_id": id})),
            false,
            false,
        )
        .await?;
        store_auth(result, generation).await
    }
}

#[tauri::command]
pub(crate) async fn activate_trial(app: AppHandle) -> Result<Subscription, String> {
    let id = install_id(&app)?;
    let res = request(
        &app,
        Method::POST,
        "/subscription/trial",
        Some(json!({
            "install_id": id,
            "device_model": "Windows PC"
        })),
        true,
        false,
    )
    .await?;
    let sub = res.get("subscription").unwrap_or(&res);
    serde_json::from_value(normalized_subscription_value(sub))
        .map_err(|e| format!("Некорректный статус: {e}"))
}
