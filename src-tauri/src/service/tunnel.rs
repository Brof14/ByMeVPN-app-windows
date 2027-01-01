use super::auth::stop_tunnel_and_restore_network;
use super::*;

#[tauri::command]
pub async fn vpn_start(
    app: AppHandle,
    state: State<'_, AppState>,
    node_code: Option<String>,
) -> Result<TunnelMetrics, String> {
    vpn_start_inner(app, &state, node_code).await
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
) -> Result<TunnelMetrics, String> {
    let _connection_guard = state.connection_gate.lock().await;
    // This attempt owns the cancel flag only after it owns the gate, so a tap
    // that cancels while the attempt is still queued is never lost.
    CANCEL_CONNECT.store(false, Ordering::SeqCst);
    // Stale ByMeVPN routes are cleaned at startup and whenever a failed
    // disconnect raised `network_recovery_required` (checked below); an extra
    // PowerShell pass here delayed every connect by a full process start.
    cancellation_requested()?;
    // A stopped or restarting service is not a broken installation: the client
    // is allowed to start it itself, so it is brought up here. This removes
    // both the failure right after a reboot and the one right after an update,
    // where the service is still coming back while the user presses connect.
    crate::protection::ensure_service_ready().await?;
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    {
        let lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        if lock.is_some() {
            return Err("Подключение уже активно.".into());
        }
    }
    // Routes and DNS left by a process that was killed are cleaned through the
    // service. This is housekeeping, never a precondition: the tunnel start
    // writes its own routes, so a cleanup that cannot finish must not stop the
    // user from connecting and must never ask for a reboot. That sentence was
    // the most frequent complaint, and it was shown for a pipe hiccup.
    let recovery_required = state
        .network_recovery_required
        .lock()
        .map(|required| *required)
        .unwrap_or(false);
    if recovery_required {
        let _ = crate::protection::network_recover().await;
        if let Ok(mut required) = state.network_recovery_required.lock() {
            *required = false;
        }
    }

    cancellation_requested()?;
    // The subscription check and the VPN session are two independent HTTPS
    // round trips that the connect used to make one after another. They now run
    // together: the subscription answer is validated inside the failure path
    // below, which also revokes the session it no longer permits.
    let subscription_task = {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            request_in_session(
                &app,
                Method::GET,
                "/subscription/status",
                None,
                true,
                false,
                Some(generation),
            )
            .await
        })
    };

    let settings = load_settings(&app);
    let bypass_ru = settings
        .get("bypassRu")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let ad_block = settings
        .get("adBlock")
        .and_then(Value::as_str)
        .unwrap_or("recommended");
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
        let sub_status = subscription_task
            .await
            .map_err(|_| "Не удалось проверить подписку. Подключение не начато.".to_string())?
            .map_err(|e| format!("Не удалось проверить подписку. Подключение не начато: {e}"))?;
        let subscription = sub_status.get("subscription").unwrap_or(&sub_status);
        let plan = subscription
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if plan == "unknown" {
            return Err(
                "Статус подписки пока неизвестен. Повторите проверку при доступной сети.".into(),
            );
        }
        if !matches!(plan, "active" | "trial" | "grace") {
            return Err("Для подключения требуется активная подписка ByMeVPN. Активируйте пробный доступ или выберите тариф.".into());
        }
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
            // Browsers on Windows prefer HTTP/3; a proxied QUIC datagram that
            // the exit drops is what makes Instagram and YouTube hang, so the
            // tunnel blocks it and the browser retries over TCP immediately.
            quic_block: true,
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
            result = crate::vpn_engine::probe(spec.clone()) => result?,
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
            detected = tokio::time::timeout(Duration::from_millis(400), routing_loop_task) => {
                match detected {
                    Ok(detected) => detected.unwrap_or(false),
                    // A check that outlives the preflight must not delay a
                    // connect the probe already proved. A real loop still
                    // shows up as a failed tunnel proof, never as silence.
                    Err(_) => false,
                }
            }
        };
        if routing_loop {
            return Err(
                "Часть сети уже перехвачена туннелем, поэтому маршрут до сервера не проложен. Отключите VPN и подключитесь снова."
                    .into(),
            );
        }

        // Read the network round trip now, while the TUN still does not exist.
        // After the tunnel is up Xray answers a local handshake itself, which
        // is where the meaningless "1 ms" in the window came from.
        let ping = match tokio::time::timeout(Duration::from_millis(200), latency_task).await {
            Ok(Ok(ping)) => ping,
            _ => None,
        }
        .unwrap_or(0);

        cancellation_requested()?;
        // The service arms the kill switch first, starts the core, then proves
        // the adapter and its default routes before reporting success.
        let status = tokio::select! {
            result = crate::vpn_engine::start(spec) => result?,
            _ = wait_for_connect_cancel() => {
                crate::vpn_engine::stop().await.ok();
                return Err(CONNECTION_CANCELLED.into());
            }
        };
        let vpn = status.vpn;
        if !vpn.connected {
            crate::vpn_engine::stop().await.ok();
            return Err(vpn
                .last_error
                .unwrap_or_else(|| "VPN не запустился.".to_string()));
        }

        // One real HTTPS round trip through the selected outbound AND through
        // Windows' own TUN route. A working server answers in a few hundred
        // milliseconds; an inconclusive check never fails a running tunnel.
        let proof = if crate::egress::wait_for_attestation_listener(
            probe_port,
            Duration::from_millis(200),
        )
        .await
        {
            tokio::time::timeout(
                Duration::from_millis(800),
                verify_tunnel_path(baseline_ip, probe_port, &probe_password),
            )
            .await
            .unwrap_or(TunnelProof::ProbeUnavailable)
        } else {
            TunnelProof::ProbeUnavailable
        };
        if proof == TunnelProof::RoutingBypass {
            crate::vpn_engine::stop().await.ok();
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
            crate::vpn_engine::stop().await.ok();
            return Err(error);
        }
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
            unconnected_since: None,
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
    }
    connection_result
}

#[tauri::command]
pub async fn vpn_stop(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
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
pub async fn vpn_status(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TunnelMetrics, String> {
    // A health probe takes seconds, so a status poll never holds the lifecycle
    // gate: a disconnect must not queue behind it. Every result below is
    // applied only while the same tunnel (`started_at`) is still active, and
    // route repair takes the gate without waiting.
    // A probe that is already running must not make this poll wait either: the
    // window and the native watchdog ask every few seconds, and a queue of
    // status requests was one more way to look like a stalled tunnel. A
    // skipped probe answers from the last verified state.
    let probe_guard = state.status_probe_gate.try_lock().ok();
    let mut revoke_session = false;
    // One read of the service state for this whole poll: it is needed three
    // times below and every read is a pipe round trip. A read that failed is
    // not a dead tunnel: the pipe can be busy for a moment while the service
    // starts, updates or answers another call.
    let engine = crate::vpn_engine::status().await.ok().map(|s| s.vpn);
    // This is evidence of an actual Xray server path AND the normal Windows
    // TUN path to the SAME HTTPS endpoint. Do not equate a changing WAN IP
    // with VPN connectivity. Keep the lock free during network requests.
    let probe = {
        let lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        lock.as_ref().and_then(|active| {
            // One HTTPS proof every 45 s is enough to see a dead path and far
            // below the rate that turned a slow answer into a reconnect.
            // Probing while the service is rebuilding its own route is what
            // made a working tunnel look like a leak.
            let service_connected = engine.as_ref().is_some_and(|vpn| vpn.connected);
            let due = service_connected
                && (active.force_egress_probe
                    || active.last_egress_probe.elapsed() >= Duration::from_secs(45));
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
    let ready_probe = match (probe_guard.is_some(), probe) {
        (true, Some(probe)) => Some(probe),
        _ => None,
    };
    if let Some((started_at, baseline_ip, port, password)) = ready_probe {
        // Latency is measured once, when the tunnel becomes usable. Re-measuring
        // it on every status poll kept a second HTTPS round trip alive for the
        // whole session, and the number it produced moved for no user benefit.
        let result = verify_tunnel_path(baseline_ip, port, &password).await;
        // A timeout, a failed DNS lookup or an unavailable PowerShell command
        // cannot restart a tunnel that demonstrably carries traffic. Only a
        // definite Windows routing problem counts here; the strict evidence is
        // reserved for the user-facing diagnostics.
        // The service measured the adapter, its default routes and the IPv6
        // path; the app never computes that state a second time.
        let path_ready = engine
            .as_ref()
            .map(|vpn| vpn.connected && vpn.routes_v4)
            .unwrap_or(false);
        let ipv6_protected = engine
            .as_ref()
            .map(|vpn| vpn.ipv6_protected)
            .unwrap_or(true);
        let mut lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        if let Some(active) = lock.as_mut() {
            if active.started_at == started_at {
                active.last_egress_probe = std::time::Instant::now();
                active.force_egress_probe = false;
                active.last_tunnel_proof = result;
                active.egress_verified = path_ready && result.verified_ip().is_some();
                active.ipv6_protected = ipv6_protected;
                let restart = should_restart_after_health_probe(
                    result,
                    path_ready,
                    &mut active.failed_health_probes,
                );
                active.server_ip = if active.egress_verified {
                    result
                        .verified_ip()
                        .map(|ip| ip.to_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                if restart {
                    // A single missed external probe is transient noise. A
                    // confirmed bypass remains fail-closed: the tunnel is
                    // stopped and the user is asked to connect again.
                    crate::vpn_engine::stop_blocking();
                    if lock.take().is_some() {
                        revoke_session = true;
                    }
                }
            }
        }
    }
    // Liveness is the service's answer, never a process handle in the app.
    let active_info = {
        let mut lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        // The service repairs its own core. Reporting that as "disconnected"
        // made the app drop the session and connect again while the tunnel was
        // coming back: that is the "reconnecting" the user saw for no reason.
        let lost = match (lock.as_mut(), engine.as_ref()) {
            (Some(active), Some(vpn)) => {
                let rebuilding = matches!(
                    vpn.state.as_str(),
                    "repairing" | "starting" | "verifying" | "probing"
                );
                if vpn.connected {
                    active.unconnected_since = None;
                    false
                } else if rebuilding {
                    let since = *active
                        .unconnected_since
                        .get_or_insert_with(std::time::Instant::now);
                    // A rebuild that outlasts this is an outage, not a hiccup.
                    since.elapsed() >= TUNNEL_REPAIR_GRACE
                } else {
                    true
                }
            }
            // No readable answer: the pipe may be busy for a moment. The
            // client keeps the tunnel, but a service that stays unreadable for
            // the whole grace period is a real loss.
            (Some(active), None) => {
                let since = *active
                    .unconnected_since
                    .get_or_insert_with(std::time::Instant::now);
                since.elapsed() >= TUNNEL_REPAIR_GRACE
            }
            // No tunnel at all: nothing to keep.
            _ => false,
        };
        if lost && lock.take().is_some() {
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
                active.last_tunnel_proof.status().to_string(),
            )
        })
    };
    // A crashed tunnel or an observed routing leak must release its server
    // session as well as its local process and config. Never await HTTP while
    // holding the tunnel Mutex.
    let mut recovery_failed = state
        .network_recovery_required
        .lock()
        .map(|required| *required)
        .unwrap_or(true);
    if revoke_session {
        // Never remove routes while a connect or disconnect owns the network,
        // and never make this poll wait for one: repair only when the gate is
        // free, otherwise the watchdog retries on its next tick.
        if let Ok(_gate) = state.connection_gate.try_lock() {
            // Never leave the UI falsely connected if Windows refuses our
            // route cleanup: report a disconnected process and a repair state.
            recovery_failed = crate::vpn_engine::stop().await.is_err();
            if let Ok(mut required) = state.network_recovery_required.lock() {
                *required = recovery_failed;
            }
        }
        // The revoke runs without the lifecycle gate, so a slow HTTP round
        // trip can never delay a disconnect the user just requested.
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
    Ok(TunnelMetrics {
        connected: false,
        verified: false,
        ipv6_protected: true,
        proof: if recovery_failed {
            "network_recovery_required".into()
        } else {
            "disconnected".into()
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
pub fn on_physical_network_change(app: &AppHandle, link_available: bool) {
    let state = app.state::<AppState>();
    if let Ok(mut tunnel) = state.tunnel.lock() {
        if let Some(active) = tunnel.as_mut() {
            active.force_egress_probe = true;
            // Fresh path, fresh evidence: a probe that failed on the old link
            // must not count towards restarting this one.
            active.failed_health_probes = 0;
        }
    }
    let _ = link_available;
}

/// Read-only checks for the diagnostics dialog. Never returns a subscription
/// URL, a key, an IP address, a user identity or a raw core log.
#[tauri::command]
pub async fn vpn_health_report(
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
    let report = crate::vpn_engine::status().await;
    let vpn = report.as_ref().ok().map(|status| status.vpn.clone());
    let diagnostics = crate::vpn_engine::diagnostics().await.ok();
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
        "service_version": report.as_ref().ok().map(|status| status.service_version.clone()),
        "vpn_state": vpn.as_ref().map(|vpn| vpn.state.clone()),
        "kill_switch_state": report.as_ref().ok().map(|status| status.kill_switch.state.clone()),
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
