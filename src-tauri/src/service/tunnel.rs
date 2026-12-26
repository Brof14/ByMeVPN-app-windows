use super::auth::stop_tunnel_and_restore_network;
use super::*;

#[tauri::command]
pub(crate) async fn vpn_start(
    app: AppHandle,
    state: State<'_, AppState>,
    node_code: Option<String>,
) -> Result<TunnelMetrics, String> {
    match vpn_start_inner(app.clone(), &state, node_code.clone(), false).await {
        Ok(metrics) => Ok(metrics),
        // A first attempt that could not confirm traffic is usually a handshake
        // that landed while Windows was still settling, not a dead country:
        // customers made it work by pressing "Повторить". Do that once here.
        Err(error) if is_transient_start_failure(&error) => {
            tokio::time::sleep(Duration::from_millis(50)).await;
            vpn_start_inner(app, &state, node_code, false).await
        }
        Err(error) => Err(error),
    }
}

/// Failures worth one automatic second attempt: the tunnel was started and
/// rolled back cleanly, so nothing is left to repair.
fn is_transient_start_failure(error: &str) -> bool {
    error.starts_with("Сервер отвечает, но интернет через него не идёт")
        || error.starts_with("VPN остановился сразу после запуска")
        || error.starts_with("Xray не открыл локальный порт проверки")
        || error.starts_with("Windows не применила маршруты VPN")
}

/// Selects the server with the smallest positive outbound latency. Used by
/// automatic mode so the fastest measured server is chosen instead of a
/// TCP-only catalog probe.
pub fn select_fastest_server_latency<S: AsRef<str>>(candidates: &[(S, u32)]) -> Option<String> {
    candidates
        .iter()
        .filter(|(_, ping)| *ping > 0)
        .min_by_key(|(_, ping)| *ping)
        .map(|(code, _)| code.as_ref().to_string())
}

async fn vpn_start_inner(
    app: AppHandle,
    state: &AppState,
    node_code: Option<String>,
    automatic: bool,
) -> Result<TunnelMetrics, String> {
    let _connection_guard = state.connection_gate.lock().await;
    // This attempt owns the cancel flag only after it owns the gate, so a tap
    // that cancels while the attempt is still queued is never lost.
    CANCEL_CONNECT.store(false, Ordering::SeqCst);
    // Stale ByMeVPN routes are cleaned at startup and whenever a failed
    // disconnect raised `network_recovery_required` (checked below); an extra
    // PowerShell pass here delayed every connect by a full process start.
    cancellation_requested()?;
    if automatic {
        let enabled = load_settings(&app)
            .get("autoReconnect")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let reconnect = state.reconnect.lock().map_err(|e| e.to_string())?;
        if !reconnect.permits_retry(enabled, &node_code) {
            return Err("Автоматическое восстановление отменено.".into());
        }
    }
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    {
        let lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        if lock.is_some() {
            return Err("Подключение уже активно.".into());
        }
    }
    let recovery_required = state
        .network_recovery_required
        .lock()
        .map(|required| *required)
        .unwrap_or(true);
    if recovery_required {
        crate::tun_health::cleanup_bymevpn_routes_after_exit()
            .await
            .map_err(|error| format!("Сначала восстановите сеть Windows: {error}"))?;
        if let Ok(mut required) = state.network_recovery_required.lock() {
            *required = false;
        }
    }

    cancellation_requested()?;
    // Check that user has an active or trial subscription before launching tunnel
    let sub_status = tokio::select! {
        result = request_in_session(
            &app,
            Method::GET,
            "/subscription/status",
            None,
            true,
            false,
            Some(generation),
        ) => result,
        _ = wait_for_connect_cancel() => return Err(CONNECTION_CANCELLED.into()),
    }
    .map_err(|e| format!("Не удалось проверить подписку. Подключение не начато: {e}"))?;
    let subscription = sub_status.get("subscription").unwrap_or(&sub_status);
    let status = subscription
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if status == "unknown" {
        return Err(
            "Статус подписки пока неизвестен. Повторите проверку при доступной сети.".into(),
        );
    }
    if !matches!(status, "active" | "trial" | "grace") {
        return Err("Для подключения требуется активная подписка ByMeVPN. Активируйте пробный доступ или выберите тариф.".into());
    }

    let settings = load_settings(&app);
    let bypass_ru = settings
        .get("bypassRu")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let ad_block = settings
        .get("adBlock")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let dns_mode = settings
        .get("dnsMode")
        .and_then(Value::as_str)
        .unwrap_or("cloudflare");
    // Split tunneling is a Windows feature: excluded applications keep using
    // the physical adapter while every other process stays in the tunnel.
    let split_apps: Vec<String> = if settings
        .get("splitTunneling")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        settings
            .get("splitTunnelingApps")
            .and_then(Value::as_array)
            .map(|apps| {
                apps.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let chosen_node = node_code.unwrap_or_else(|| "auto".to_string());
    let reconnect_node = chosen_node.clone();
    let id = install_id(&app)?;

    // Start the baseline check before session/config validation, then await it
    // after the real-server preflight. This keeps the comparison before any
    // Windows route change while overlapping it with Xray startup work.
    let baseline_task = tauri::async_runtime::spawn(crate::egress::public_egress_ip());
    let session_val = tokio::select! {
        result = request_in_session(
            &app,
            Method::POST,
            "/vpn/session",
            Some(json!({
                "node_code": chosen_node,
                "install_id": id
            })),
            true,
            false,
            Some(generation),
        ) => result,
        _ = wait_for_connect_cancel() => {
            baseline_task.abort();
            return Err(CONNECTION_CANCELLED.into());
        }
    };
    let session_val = match session_val {
        Ok(value) => value,
        Err(error) => {
            baseline_task.abort();
            return Err(format!("Не удалось открыть сессию VPN: {error}"));
        }
    };

    // Every failure after creating a server session must revoke the session.
    // This prevents exhausted device slots after invalid configs, missing
    // components or unexpected Xray startup failures.
    // The privileged service owns the engine. The app never spawns Xray, never
    // creates an adapter and never changes a route: it sends this session and
    // receives a state. Every failure after creating a server session still
    // revokes it, so a broken attempt never leaves a device slot taken.
    let kill_switch_enabled = load_settings(&app)["killSwitch"] == serde_json::Value::Bool(true);
    let connection_result: Result<TunnelMetrics, String> = async {
        let session = session_val.get("session").unwrap_or(&session_val);
        let host = session
            .get("server")
            .and_then(Value::as_str)
            .ok_or("Сервер не вернул адрес VPN.")?;
        // Used only to time one TCP handshake and to allowlist the endpoint.
        let endpoint_port = session
            .get("port")
            .and_then(Value::as_u64)
            .filter(|port| (1..=65535).contains(port))
            .unwrap_or(443) as u16;
        // Detect a routing loop before the service installs TUN routes: the
        // endpoint must remain reachable through the physical gateway.
        let routing_loop_task = {
            let endpoint = host.to_string();
            tauri::async_runtime::spawn(async move {
                crate::tun_health::detect_routing_loop(&endpoint).await
            })
        };
        let server_name = session
            .get("display_name")
            .or_else(|| session.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(host)
            .to_string();
        let country = session
            .get("country")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        // The port is bound only on localhost, and its secret is unique for
        // each connection. No listener is exposed on a physical adapter.
        let reservation = std::net::TcpListener::bind(("127.0.0.1", 0))
            .map_err(|_| "Не удалось подготовить локальную проверку VPN.")?;
        let probe_port = reservation
            .local_addr()
            .map_err(|_| "Не удалось определить локальный порт проверки VPN.")?
            .port();
        drop(reservation);
        let probe_password = Uuid::new_v4().simple().to_string();
        let spec = bymevpn_service::protocol::TunnelSpec {
            endpoint_host: host.to_string(),
            endpoint_port,
            bypass_ru,
            ad_block: ad_block.to_string(),
            dns_mode: dns_mode.to_string(),
            split_apps: split_apps.clone(),
            session: session.clone(),
            probe_port,
            probe_password: probe_password.clone(),
            kill_switch: kill_switch_enabled,
        };

        // Report the network round trip to the server endpoint here, before
        // the TUN exists: afterwards Xray's own stack answers locally.
        let latency_host = host.to_string();
        let latency_task = tauri::async_runtime::spawn(async move {
            crate::latency::probe(&latency_host, endpoint_port, Duration::from_millis(900))
                .await
                .map(|latency| latency.median)
        });

        cancellation_requested()?;
        // TUN-free proof: the service runs the real selected outbound with no
        // adapter, no route and no DNS change on the machine, so a broken
        // server can never blackhole the PC.
        let probe = tokio::select! {
            result = crate::vpn_engine::request(bymevpn_service::protocol::Command::TunnelProbe { tunnel: spec.clone() }) => {
                result?
                    .and_then(|status| status.probe)
                    .ok_or_else(|| "Служба VPN не подтвердила проверку сервера.".to_string())?
            },
            _ = wait_for_connect_cancel() => return Err(CONNECTION_CANCELLED.into()),
        };
        if !probe.running || !probe.listener {
            return Err(format!(
                "{}. Маршруты Windows не менялись. Попробуйте другой сервер.",
                probe.detail
            ));
        }

        // A missing external baseline is not a tunnel failure by itself, but it
        // must remain explicitly unverified. Join before the TUN exists so this
        // request can never accidentally measure the VPN egress.
        let baseline_ip =
            match tokio::time::timeout(Duration::from_millis(300), baseline_task).await {
                Ok(Ok(Ok(ip))) => Some(ip),
                _ => None,
            };
        let routing_loop = tokio::select! {
            _ = wait_for_connect_cancel() => return Err(CONNECTION_CANCELLED.into()),
            detected = routing_loop_task => detected.unwrap_or(false),
        };
        if routing_loop {
            return Err(
                "Часть сети уже перехвачена туннелем, поэтому маршрут до сервера не проложен. Отключите VPN и подключитесь снова."
                    .into(),
            );
        }

        cancellation_requested()?;
        // The service arms the kill switch first, starts the core, then proves
        // the adapter and its default routes before reporting success.
        let status = tokio::select! {
            result = crate::vpn_engine::request(bymevpn_service::protocol::Command::TunnelStart { tunnel: spec }) => {
                result?
                    .ok_or_else(|| "Служба VPN не подтвердила подключение.".to_string())?
            },
            _ = wait_for_connect_cancel() => {
                crate::vpn_engine::request(bymevpn_service::protocol::Command::TunnelStop).await.ok();
                return Err(CONNECTION_CANCELLED.into());
            }
        };
        let vpn = status.vpn;
        if !vpn.connected {
            crate::vpn_engine::request(bymevpn_service::protocol::Command::TunnelStop).await.ok();
            return Err(vpn
                .last_error
                .unwrap_or_else(|| "VPN не запустился.".to_string()));
        }

        // One real HTTPS round trip through the selected outbound AND through
        // Windows' own TUN route. A working server answers in a few hundred
        // milliseconds; an inconclusive check never fails a running tunnel.
        let proof = if crate::egress::wait_for_attestation_listener(
            probe_port,
            Duration::from_millis(600),
        )
        .await
        {
            tokio::time::timeout(
                Duration::from_millis(1500),
                verify_tunnel_path(baseline_ip, probe_port, &probe_password),
            )
            .await
            .unwrap_or(TunnelProof::ProbeUnavailable)
        } else {
            TunnelProof::ProbeUnavailable
        };
        if proof == TunnelProof::RoutingBypass {
            crate::vpn_engine::request(bymevpn_service::protocol::Command::TunnelStop).await.ok();
            return Err(
                "Трафик прошёл мимо VPN. Обычный интернет уже восстановлен — нажмите «Повторить» или выберите другую страну."
                    .into(),
            );
        }
        let verified_ip = proof.verified_ip();
        // The service measured the adapter and its routes; a physical IPv6
        // path without a tunnel default route is never reported as protected.
        let ipv6_protected = vpn.ipv6_protected;

        let auth_guard = REFRESH_LOCK.lock().await;
        if let Err(error) = require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))
        {
            drop(auth_guard);
            crate::vpn_engine::request(bymevpn_service::protocol::Command::TunnelStop).await.ok();
            return Err(error);
        }
        let ping = match tokio::time::timeout(Duration::from_millis(250), latency_task).await {
            Ok(Ok(ping)) => ping,
            _ => None,
        }
        .unwrap_or(0);
        let active = ActiveTunnel {
            host: host.to_string(),
            endpoint_port,
            started_at: std::time::Instant::now(),
            _node_code: chosen_node,
            server_name: server_name.clone(),
            country: country.clone(),
            server_ip: verified_ip.map(|ip| ip.to_string()).unwrap_or_default(),
            last_egress_probe: std::time::Instant::now(),
            force_egress_probe: false,
            cached_ping_ms: ping,
            baseline_ip,
            egress_verified: verified_ip.is_some(),
            ipv6_protected,
            failed_health_probes: 0,
            probe_port,
            probe_password,
            last_tunnel_proof: proof,
        };
        *state.tunnel.lock().map_err(|e| e.to_string())? = Some(active);

        Ok(TunnelMetrics {
            connected: true,
            verified: verified_ip.is_some() && ipv6_protected,
            ipv6_protected,
            proof: proof.status().into(),
            connected_seconds: 0,
            download_mbps: 0.0,
            upload_mbps: 0.0,
            ping_ms: ping,
            server_name,
            country,
            ip: verified_ip.map(|ip| ip.to_string()).unwrap_or_default(),
        })
    }
    .await;
    if connection_result.is_err() {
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
    } else if let Ok(mut reconnect) = state.reconnect.lock() {
        reconnect.connected(reconnect_node);
    }
    connection_result
}

#[tauri::command]
pub(crate) async fn vpn_stop(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    // Signal the attempt that may still hold the lifecycle gate, then wait for
    // it. Disconnect therefore interrupts a connect instead of queueing behind
    // it until the whole handoff finishes.
    CANCEL_CONNECT.store(true, Ordering::SeqCst);
    let _connection_guard = state.connection_gate.lock().await;
    // Stop the tunnel and hand route/DNS cleanup to a single background task.
    // A second PowerShell pass spawned here used to run beside that one, and the
    // two competed for the same adapter: two process starts to do one job.
    let cleanup = stop_tunnel_and_restore_network(&state).await;
    // Revoke even if route cleanup failed: don't retain an active server slot.
    // Run in the background so disconnect stays instant; a failed revoke is
    // retried on the next connect's session creation.
    let app_for_revoke = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = request(
            &app_for_revoke,
            Method::DELETE,
            "/vpn/session",
            None,
            true,
            false,
        )
        .await;
    });
    CANCEL_CONNECT.store(false, Ordering::SeqCst);
    cleanup
}

#[tauri::command]
pub(crate) async fn vpn_status(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TunnelMetrics, String> {
    // A failed pipe read is not proof that the tunnel stopped. Returning an
    // error preserves the last known UI state and prevents the outer watchdog
    // from starting a second VPN session while the service is merely busy.
    let _probe_guard = state.status_probe_gate.lock().await;
    let service_vpn = crate::vpn_engine::request(bymevpn_service::protocol::Command::Status)
        .await?
        .ok_or_else(crate::vpn_engine::service_unavailable)?;
    if tunnel_lifecycle_is_pending(service_vpn.vpn.connected, &service_vpn.vpn.state) {
        return Err("Служба VPN выполняет операцию с туннелем.".into());
    }
    let mut service_running = service_vpn.vpn.connected
        || matches!(
            service_vpn.vpn.state.as_str(),
            "connected" | "repairing" | "starting" | "verifying"
        );
    let path_ready = service_vpn.vpn.connected && service_vpn.vpn.routes_v4;
    let ipv6_protected = service_vpn.vpn.ipv6_protected;

    // Public egress verification is diagnostic, not a liveness signal. Keep
    // the interval deliberately longer than the 2–5 s service/UI status loop.
    let probe = {
        let lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        lock.as_ref().and_then(|active| {
            let due = active.force_egress_probe
                || active.last_egress_probe.elapsed() >= Duration::from_secs(20);
            due.then(|| {
                (
                    active.started_at,
                    active.baseline_ip,
                    active.probe_port,
                    active.probe_password.clone(),
                )
            })
        })
    };

    let mut revoke_session = false;
    let mut service_stopped = false;
    let mut terminal_proof: Option<String> = None;
    if let Some((started_at, baseline_ip, port, password)) = probe {
        let result = verify_tunnel_path(baseline_ip, port, &password).await;
        let should_stop = {
            let mut lock = state.tunnel.lock().map_err(|e| e.to_string())?;
            if let Some(active) = lock
                .as_mut()
                .filter(|active| active.started_at == started_at)
            {
                active.last_egress_probe = std::time::Instant::now();
                active.force_egress_probe = false;
                active.last_tunnel_proof = result;
                active.egress_verified = path_ready && result.verified_ip().is_some();
                active.ipv6_protected = ipv6_protected;
                active.server_ip = if active.egress_verified {
                    result
                        .verified_ip()
                        .map(|ip| ip.to_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                should_restart_after_health_probe(
                    result,
                    path_ready,
                    &mut active.failed_health_probes,
                )
            } else {
                false
            }
        };

        if should_stop {
            // Do not race a user-requested stop, connect, or server switch.
            // If another lifecycle operation owns the gate, mark this proof
            // dirty and repeat it on the next status tick.
            if let Ok(_lifecycle_guard) = state.connection_gate.try_lock() {
                let still_same_tunnel = state
                    .tunnel
                    .lock()
                    .map(|lock| {
                        lock.as_ref()
                            .is_some_and(|active| active.started_at == started_at)
                    })
                    .unwrap_or(false);
                if still_same_tunnel
                    && crate::vpn_engine::request_blocking(
                        bymevpn_service::protocol::Command::TunnelStop,
                    )
                    .is_ok()
                {
                    if let Ok(mut lock) = state.tunnel.lock() {
                        if lock
                            .as_ref()
                            .is_some_and(|active| active.started_at == started_at)
                        {
                            lock.take();
                            revoke_session = true;
                            service_stopped = true;
                        }
                    }
                    if service_stopped {
                        service_running = false;
                        terminal_proof = Some("routing_bypass".to_string());
                        if let Ok(mut reconnect) = state.reconnect.lock() {
                            reconnect.manually_stopped();
                        }
                    }
                }
            } else if let Ok(mut lock) = state.tunnel.lock() {
                if let Some(active) = lock
                    .as_mut()
                    .filter(|active| active.started_at == started_at)
                {
                    active.force_egress_probe = true;
                }
            }
        }
    }

    let active_info = {
        let mut lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        let exited = lock.is_some() && !service_running;
        if exited && lock.take().is_some() {
            revoke_session = true;
        }
        lock.as_ref().map(|active| {
            (
                active.started_at.elapsed().as_secs(),
                active.server_name.clone(),
                active.country.clone(),
                active.server_ip.clone(),
                active.egress_verified,
                active.ipv6_protected,
                active.cached_ping_ms,
                if service_vpn.vpn.state == "repairing" {
                    "repairing".to_string()
                } else {
                    active.last_tunnel_proof.status().to_string()
                },
            )
        })
    };

    // A service-owned tunnel can outlive the GUI process. Reconstruct only
    // display state from the service's authoritative report; no session secret
    // or configuration is persisted in the desktop process.
    if service_running && active_info.is_none() {
        if let Ok(mut reconnect) = state.reconnect.lock() {
            reconnect.connected("auto".to_string());
        }
    }

    let mut recovery_failed = state
        .network_recovery_required
        .lock()
        .map(|required| *required)
        .unwrap_or(true);
    if revoke_session {
        if let Ok(_gate) = state.connection_gate.try_lock() {
            // A fail-closed stop already completed under the lifecycle gate.
            // For an externally exited process, still run scoped network cleanup.
            recovery_failed = if service_stopped {
                false
            } else {
                crate::vpn_engine::request(bymevpn_service::protocol::Command::TunnelStop)
                    .await
                    .is_err()
            };
            if let Ok(mut required) = state.network_recovery_required.lock() {
                *required = recovery_failed;
            }
        }
        let _ = request(&app, Method::DELETE, "/vpn/session", None, true, false).await;
    }

    if let Some((elapsed, server_name, country, ip, verified, ipv6_protected, ping, proof)) =
        active_info
    {
        return Ok(TunnelMetrics {
            connected: true,
            verified: verified && ipv6_protected,
            ipv6_protected,
            proof,
            connected_seconds: elapsed,
            download_mbps: 0.0,
            upload_mbps: 0.0,
            ping_ms: ping,
            server_name,
            country,
            ip,
        });
    }

    if service_running {
        return Ok(TunnelMetrics {
            connected: true,
            verified: false,
            ipv6_protected,
            proof: if service_vpn.vpn.state == "repairing" {
                "repairing".into()
            } else {
                "service_connected".into()
            },
            connected_seconds: service_vpn.vpn.uptime_seconds,
            download_mbps: 0.0,
            upload_mbps: 0.0,
            ping_ms: 0,
            server_name: String::new(),
            country: String::new(),
            ip: String::new(),
        });
    }

    Ok(TunnelMetrics {
        connected: false,
        verified: false,
        ipv6_protected: true,
        proof: if recovery_failed {
            "network_recovery_required".into()
        } else {
            terminal_proof.unwrap_or_else(|| "disconnected".into())
        },
        connected_seconds: 0,
        download_mbps: 0.0,
        upload_mbps: 0.0,
        ping_ms: 0,
        server_name: String::new(),
        country: String::new(),
        ip: String::new(),
    })
}

/// Called by the native watchdog when Windows reports that a different
/// physical interface now carries public traffic (Wi-Fi → Ethernet, a new
/// Wi-Fi network) or that the link disappeared and came back.
///
/// The Android client re-probes routes the moment ConnectivityManager reports
/// a network change; without this, a desktop tunnel kept serving the previous
/// adapter's proof for up to 20 seconds and then waited out a reconnect
/// backoff earned by a network that no longer existed.
///
/// `link_available` is false while the machine is offline: the pending probe is
/// still forced (so a dead tunnel is noticed), but the reconnect timer is only
/// reset once there is a path to try it on.
pub(crate) fn on_physical_network_change(app: &AppHandle, link_available: bool) {
    let state = app.state::<AppState>();
    if let Ok(mut tunnel) = state.tunnel.lock() {
        if let Some(active) = tunnel.as_mut() {
            active.force_egress_probe = true;
            // Fresh path, fresh evidence: a probe that failed on the old link
            // must not count towards restarting this one.
            active.failed_health_probes = 0;
        }
    }
    if link_available {
        if let Ok(mut reconnect) = state.reconnect.lock() {
            reconnect.retry_now();
        }
    }
}

/// Called only by the native watchdog after it has confirmed the tunnel is
/// down. A successful user-initiated connection arms recovery; a manual stop
/// disarms it. Failed initial connects therefore never trigger background
/// retries.
pub(crate) async fn auto_reconnect_if_due(app: AppHandle) {
    let state = app.state::<AppState>();
    let enabled = load_settings(&app)
        .get("autoReconnect")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let node_code = state
        .reconnect
        .lock()
        .ok()
        .and_then(|mut reconnect| reconnect.due_node(enabled, reconnect_clock_now()));
    if let Some(node_code) = node_code {
        let _ = vpn_start_inner(app.clone(), &app.state::<AppState>(), Some(node_code), true).await;
    }
}

/// Read-only checks for the diagnostics dialog. Never returns a subscription
/// URL, a key, an IP address, a user identity or a raw core log.
#[tauri::command]
pub(crate) async fn vpn_health_report(
    _app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    let (process_tracked, baseline_ip, tunnel_started_at, probe_auth) = {
        let guard = state.tunnel.lock().map_err(|e| e.to_string())?;
        match guard.as_ref() {
            Some(tunnel) => (
                true,
                tunnel.baseline_ip,
                Some(tunnel.started_at),
                Some((tunnel.probe_port, tunnel.probe_password.clone())),
            ),
            None => (false, None, None, None),
        }
    };
    let baseline_known = baseline_ip.is_some();
    // The service owns every measurement the user sees: adapter, default
    // routes, IPv6 protection and the reason a tunnel stopped.
    let report = crate::vpn_engine::request(bymevpn_service::protocol::Command::Status).await;
    let vpn = report
        .as_ref()
        .ok()
        .and_then(|status| status.as_ref())
        .map(|status| status.vpn.clone());
    let diagnostics = crate::vpn_engine::request(bymevpn_service::protocol::Command::Diagnostics)
        .await
        .ok()
        .flatten()
        .and_then(|status| status.diagnostics);
    let dns_resolution = if process_tracked {
        crate::tun_health::dns_resolution_check().await
    } else {
        None
    };
    let (egress_probe, ip_verified, runtime_healthy) = if let Some((port, password)) = probe_auth {
        let _probe_guard = state.status_probe_gate.lock().await;
        let proof = verify_tunnel_path(baseline_ip, port, &password).await;
        let route_ok = vpn
            .as_ref()
            .map(|vpn| vpn.connected && vpn.routes_v4)
            .unwrap_or(false);
        let mut lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        let mut verified = false;
        if let Some(tunnel) = lock
            .as_mut()
            .filter(|active| Some(active.started_at) == tunnel_started_at)
        {
            verified = route_ok && proof.verified_ip().is_some();
            tunnel.last_tunnel_proof = proof;
            tunnel.last_egress_probe = std::time::Instant::now();
            tunnel.egress_verified = verified;
            tunnel.ipv6_protected = vpn.as_ref().map(|vpn| vpn.ipv6_protected).unwrap_or(false);
            tunnel.server_ip = if verified {
                proof
                    .verified_ip()
                    .map(|ip| ip.to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
        }
        (proof.status(), verified, verified)
    } else {
        ("not_running", false, false)
    };
    let network_recovery_required = state
        .network_recovery_required
        .lock()
        .map(|required| *required)
        .unwrap_or(true);
    let service_reachable = report.is_ok();
    Ok(json!({
        "process_tracked": process_tracked,
        "ip_verified": ip_verified,
        "baseline_known": baseline_known,
        "service_reachable": service_reachable,
        "service_version": report.as_ref().ok().and_then(|status| status.as_ref()).map(|status| status.service_version.clone()),
        "vpn_state": vpn.as_ref().map(|vpn| vpn.state.clone()),
        "kill_switch_state": report.as_ref().ok().and_then(|status| status.as_ref()).map(|status| status.kill_switch.state.clone()),
        "adapter": if vpn.as_ref().map(|vpn| vpn.adapter_present).unwrap_or(false) {
            "up"
        } else {
            "missing"
        },
        "ipv4_default": vpn.as_ref().map(|vpn| vpn.routes_v4).unwrap_or(false),
        "ipv6_default": vpn.as_ref().map(|vpn| vpn.routes_v6).unwrap_or(false),
        "physical_ipv6": vpn.as_ref().map(|vpn| !vpn.ipv6_protected).unwrap_or(false),
        "ipv6_leak": vpn.as_ref().map(|vpn| !vpn.ipv6_protected).unwrap_or(false),
        "ipv6_protected": vpn.as_ref().map(|vpn| vpn.ipv6_protected).unwrap_or(false),
        "dns_servers": vpn.as_ref().map(|vpn| vpn.dns_servers).unwrap_or(0),
        "effective_ipv4": vpn.as_ref().map(|vpn| vpn.routes_v4).unwrap_or(false),
        "dns_resolution": dns_resolution,
        "egress_probe": egress_probe,
        "runtime_healthy": runtime_healthy,
        "network_recovery_required": network_recovery_required,
        "xray_hint": "unknown",
        "report": diagnostics.unwrap_or_default()
    }))
}
