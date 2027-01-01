#[cfg(test)]
mod tests {
use super::*;
use serde_json::json;

fn session() -> serde_json::Value {
    json!({"protocol":"vless", "server":"192.0.2.1", "port":443,
      "uuid":"11111111-1111-4111-8111-111111111111", "security":"reality",
      "server_name":"example.com", "public_key":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
      "short_id":"0123456789abcdef", "network":"tcp"})
}

#[test]
fn builds_system_tun_config_from_valid_session() {
    let result = build_tun_config(&session()).unwrap();
    assert_eq!(result["inbounds"][0]["protocol"], "tun");
    assert_eq!(result["routing"]["rules"][0]["inboundTag"][0], "tun");
    assert_eq!(result["routing"]["rules"][0]["port"], "53");
    assert_eq!(result["routing"]["rules"][0]["outboundTag"], "dns-out");
    assert_eq!(
        result["routing"]["rules"][1]["inboundTag"][0],
        "bymevpn-dns-query"
    );
    assert_eq!(result["routing"]["rules"][1]["outboundTag"], "proxy");
    assert_eq!(result["outbounds"][3]["protocol"], "dns");
    assert_eq!(result["dns"]["tag"], "bymevpn-dns-query");
    assert_eq!(result["dns"]["servers"][0], "1.1.1.1");
    assert_eq!(
        result["inbounds"][0]["settings"]["autoSystemRoutingTable"][0],
        "0.0.0.0/0"
    );
    assert_eq!(
        result["inbounds"][0]["settings"]["autoSystemRoutingTable"][1],
        "::/0"
    );
    assert_eq!(
        result["inbounds"][0]["settings"]["autoOutboundsInterface"],
        "auto"
    );
    assert_eq!(
        result["outbounds"][0]["settings"]["vnext"][0]["address"],
        "192.0.2.1"
    );
    assert_eq!(
        result["outbounds"][0]["streamSettings"]["security"],
        "reality"
    );
}

#[test]
fn refuses_tun_configs_without_both_dns_and_misconfig_leak_protections() {
    let config = build_tun_config(&session()).unwrap();
    assert!(enforce_tun_invariants(&config).is_ok());

    for required in ["dns", "misconfigtun"] {
        let mut unsafe_config = config.clone();
        let rules = unsafe_config["inbounds"][0]["settings"]["autoSystemWfpBlockLeak"]
            .as_array_mut()
            .unwrap();
        rules.retain(|entry| entry != required);
        assert!(
            enforce_tun_invariants(&unsafe_config).is_err(),
            "TUN config must retain the {required} WFP leak protection"
        );
    }
}

#[test]
fn vless_tcp_does_not_add_experimental_socket_options() {
    let tcp = build_tun_config(&session()).unwrap();
    assert!(tcp["outbounds"][0]["streamSettings"]
        .get("sockopt")
        .is_none());

    let mut hysteria = session();
    hysteria["protocol"] = json!("hysteria2");
    hysteria["network"] = json!("udp");
    hysteria["security"] = json!("tls");
    hysteria["uuid"] = json!("subscription-auth");
    hysteria["public_key"] = json!("");
    assert!(
        build_tun_config(&hysteria).unwrap()["outbounds"][0]["streamSettings"]
            .get("sockopt")
            .is_none()
    );
}

#[test]
fn rejects_unsupported_or_incomplete_sessions() {
    let mut invalid = session();
    invalid["protocol"] = json!("hysteria2");
    assert!(build_tun_config(&invalid).is_err());
    invalid = session();
    invalid["uuid"] = json!("broken");
    assert!(build_tun_config(&invalid).is_err());
    invalid = session();
    invalid["public_key"] = json!("");
    assert!(build_tun_config(&invalid).is_err());
    invalid = session();
    invalid["server"] = json!("example.com/path");
    assert!(build_tun_config(&invalid).is_err());
}

#[test]
fn server_support_matches_full_windows_configuration_validation() {
    assert!(supports_windows_session(&session()));

    let mut unsupported_flow = session();
    unsupported_flow["flow"] = json!("xtls-rprx-vision-invalid");
    assert!(!supports_windows_session(&unsupported_flow));

    let mut missing_key = session();
    missing_key["public_key"] = json!(null);
    assert!(!supports_windows_session(&missing_key));
}

#[test]
fn supports_android_hysteria2_sessions_and_salamander_obfuscation() {
    let mut session = session();
    session["protocol"] = json!("hysteria2");
    session["network"] = json!("udp");
    session["security"] = json!("tls");
    session["uuid"] = json!("subscription-auth");
    session["public_key"] = json!("");
    session["encryption"] = json!("salamander");
    session["flow"] = json!("obfuscation-password");

    assert!(supports_windows_session(&session));
    let config = build_tun_config(&session).unwrap();
    assert_eq!(config["outbounds"][0]["protocol"], "hysteria");
    assert_eq!(config["outbounds"][0]["settings"]["version"], 2);
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["network"],
        "hysteria"
    );
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["hysteriaSettings"]["auth"],
        "subscription-auth"
    );
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["finalmask"]["udp"][0]["type"],
        "salamander"
    );
}

#[test]
fn vless_never_silently_downgrades_server_encryption() {
    let mut config = session();
    config["encryption"] = json!("unsupported-encryption");
    assert!(build_tun_config(&config).is_err());
    config["encryption"] =
        json!("mlkem768x25519plus.other.1rtt.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
    assert!(build_tun_config(&config).is_err());
    config["encryption"] = json!(
        "mlkem768x25519plus.native.1rtt.99-0-100.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    );
    assert!(build_tun_config(&config).is_err());
    config["encryption"] = json!("none");
    assert!(build_tun_config(&config).is_ok());
}

#[test]
fn vless_mlkem_encryption_is_passed_through_without_downgrade() {
    let mut config = session();
    let encryption =
        "mlkem768x25519plus.native.1rtt.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    config["encryption"] = json!(encryption);
    let generated = build_tun_config(&config).unwrap();
    assert_eq!(
        generated["outbounds"][0]["settings"]["vnext"][0]["users"][0]["encryption"],
        encryption
    );
    assert!(supports_windows_session(&config));
}

#[cfg(windows)]
#[test]
fn xray_accepts_android_vless_mlkem_encryption_config() {
    let xray = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../vendor/runtime/windows-x64/xray.exe");
    for key_length in [32, 1184] {
        let key = URL_SAFE_NO_PAD.encode(vec![0_u8; key_length]);
        let mut node = session();
        node["encryption"] = json!(format!(
            "mlkem768x25519plus.native.1rtt.100-111-1111.75-0-111.50-0-3333.{key}"
        ));
        let config = build_tun_config(&node).unwrap();
        let path =
            std::env::temp_dir().join(format!("bymevpn-vless-mlkem-{}.json", Uuid::new_v4()));
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let result = std::process::Command::new(&xray)
            .args(["run", "-test", "-config"])
            .arg(&path)
            .output();
        let _ = std::fs::remove_file(path);
        let output = result.expect("Verified Xray runtime must be available");
        assert!(
            output.status.success(),
            "Xray rejected the Android VLESS Encryption config with a {key_length}-byte key: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn grpc_accepts_android_transport_aliases() {
    let mut config = session();
    config["network"] = json!("grpc");
    config["serviceName"] = json!("vpn-service");
    config["mode"] = json!("multi");
    let result = build_tun_config(&config).unwrap();
    let grpc = &result["outbounds"][0]["streamSettings"]["grpcSettings"];
    assert_eq!(grpc["serviceName"], "vpn-service");
    assert_eq!(grpc["multiMode"], true);
}

#[test]
fn accepts_android_hysteria_session_aliases_and_protocol_defaults() {
    let mut session = session();
    session["protocol"] = json!("hy2");
    session["address"] = session["server"].clone();
    session.as_object_mut().unwrap().remove("server");
    session["serverName"] = json!("hy2.example.com");
    session.as_object_mut().unwrap().remove("server_name");
    session["password"] = json!("subscription-auth");
    session.as_object_mut().unwrap().remove("uuid");
    session["obfs"] = json!("SALAMANDER");
    session["obfs-password"] = json!("obfuscation-password");
    session.as_object_mut().unwrap().remove("encryption");
    session.as_object_mut().unwrap().remove("flow");
    session.as_object_mut().unwrap().remove("network");
    session.as_object_mut().unwrap().remove("security");

    let config = build_tun_config(&session).unwrap();
    let stream = &config["outbounds"][0]["streamSettings"];
    assert_eq!(stream["network"], "hysteria");
    assert_eq!(stream["security"], "tls");
    assert_eq!(stream["hysteriaSettings"]["auth"], "subscription-auth");
    assert_eq!(stream["tlsSettings"]["serverName"], "hy2.example.com");
    assert_eq!(
        stream["finalmask"]["udp"][0]["settings"]["password"],
        "obfuscation-password"
    );
}

#[test]
fn supports_android_vless_xhttp_with_tls() {
    let mut session = session();
    session["security"] = json!("tls");
    session["public_key"] = json!(null);
    session["network"] = json!("xhttp");
    session["transport_path"] = json!("/edge");
    session["transport_host"] = json!("cdn.example.com");
    session["transport_mode"] = json!("stream-up");

    assert!(supports_windows_session(&session));
    let config = build_tun_config(&session).unwrap();
    assert_eq!(config["outbounds"][0]["protocol"], "vless");
    assert_eq!(config["outbounds"][0]["streamSettings"]["network"], "xhttp");
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["xhttpSettings"]["path"],
        "/edge"
    );
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["tlsSettings"]["serverName"],
        "example.com"
    );
    assert!(config["outbounds"][0]["settings"]["vnext"][0]["users"][0]
        .get("flow")
        .is_none());
}

#[test]
fn honors_explicit_empty_reality_flow_and_never_defaults_vision_for_tls() {
    let mut reality = session();
    reality.as_object_mut().unwrap().remove("flow");
    let config = build_tun_config(&reality).unwrap();
    assert!(config["outbounds"][0]["settings"]["vnext"][0]["users"][0]
        .get("flow")
        .is_none());
    reality["flow"] = json!("");
    let config = build_tun_config(&reality).unwrap();
    assert!(config["outbounds"][0]["settings"]["vnext"][0]["users"][0]
        .get("flow")
        .is_none());

    let mut tls = session();
    tls["security"] = json!("tls");
    tls["public_key"] = json!(null);
    let config = build_tun_config(&tls).unwrap();
    assert!(config["outbounds"][0]["settings"]["vnext"][0]["users"][0]
        .get("flow")
        .is_none());
}

#[test]
fn tls_alpn_matches_android_subscription_without_invented_defaults() {
    let mut tls = session();
    tls["security"] = json!("tls");
    tls["public_key"] = json!(null);
    tls["alpn"] = json!(["h2", "http/1.1"]);
    let config = build_tun_config(&tls).unwrap();
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["tlsSettings"]["alpn"],
        json!(["h2", "http/1.1"])
    );

    tls.as_object_mut().unwrap().remove("alpn");
    let config = build_tun_config(&tls).unwrap();
    assert!(config["outbounds"][0]["streamSettings"]["tlsSettings"]
        .get("alpn")
        .is_none());
}

#[test]
fn supports_android_alpn_csv_hysteria_defaults_and_missing_sni() {
    let mut tls = session();
    tls["security"] = json!("tls");
    tls["public_key"] = json!(null);
    tls["server_name"] = json!("");
    tls["alpn"] = json!(" h2, http/1.1 ");
    let config = build_tun_config(&tls).unwrap();
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["tlsSettings"]["alpn"],
        json!(["h2", "http/1.1"])
    );
    assert!(config["outbounds"][0]["streamSettings"]["tlsSettings"]
        .get("serverName")
        .is_none());

    let mut hy2 = tls.clone();
    hy2["protocol"] = json!("hysteria2");
    hy2["network"] = json!("udp");
    hy2["uuid"] = json!("server-supplied-auth");
    hy2["alpn"] = json!(["h3", "custom-protocol"]);
    let config = build_tun_config(&hy2).unwrap();
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["tlsSettings"]["alpn"],
        json!(["h3", "custom-protocol"])
    );
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["tlsSettings"]["serverName"],
        session()["server"]
    );
    hy2.as_object_mut().unwrap().remove("alpn");
    let config = build_tun_config(&hy2).unwrap();
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["tlsSettings"]["alpn"],
        json!(["h3"])
    );
}

#[test]
fn accepts_valid_ipv6_server_and_numeric_string_port() {
    let mut ipv6 = session();
    ipv6["server"] = json!("2001:db8::1");
    ipv6["port"] = json!("16287");
    let config = build_tun_config(&ipv6).unwrap();
    assert_eq!(
        config["outbounds"][0]["settings"]["vnext"][0]["address"],
        "2001:db8::1"
    );
    assert_eq!(
        config["outbounds"][0]["settings"]["vnext"][0]["port"],
        16287
    );
}

#[test]
fn rejects_missing_or_invalid_port_and_malformed_alpn() {
    let mut missing_port = session();
    missing_port.as_object_mut().unwrap().remove("port");
    assert!(build_tun_config(&missing_port).is_err());

    let mut tls = session();
    tls["security"] = json!("tls");
    tls["public_key"] = json!(null);
    tls["alpn"] = json!({"bogus": "h2"});
    assert!(build_tun_config(&tls).is_err());

    tls["alpn"] = json!(["h2", 17]);
    assert!(build_tun_config(&tls).is_err());
}

#[test]
fn validates_dns_mode_and_generates_provider_addresses() {
    let config = build_tun_config_ext(&session(), true, "none", "adguard").unwrap();
    // The Russian resolver answers Russian names first and is queried
    // directly; the chosen provider answers everything else.
    assert_eq!(config["dns"]["servers"][0]["address"], "77.88.8.8");
    assert_eq!(
        config["dns"]["servers"][0]["domains"][0],
        "geosite:category-ru"
    );
    assert_eq!(config["dns"]["servers"][1]["address"], "77.88.8.1");
    assert_eq!(config["dns"]["servers"][2], "94.140.14.14");
    assert_eq!(config["inbounds"][0]["settings"]["dns"][0], "94.140.14.14");
    assert!(build_tun_config_ext(&session(), true, "none", "untrusted").is_err());
}

#[test]
fn authenticated_local_probe_is_forced_through_the_selected_vpn_outbound() {
    let mut config = build_tun_config(&session()).unwrap();
    add_attestation_http_inbound(&mut config, 38271, "byme", "random-secret").unwrap();
    assert_eq!(config["inbounds"][1]["protocol"], "http");
    assert_eq!(config["inbounds"][1]["listen"], "127.0.0.1");
    assert_eq!(config["inbounds"][1]["port"], 38271);
    assert_eq!(
        config["inbounds"][1]["settings"]["users"][0]["user"],
        "byme"
    );
    assert_eq!(
        config["inbounds"][1]["settings"]["users"][0]["pass"],
        "random-secret"
    );
    assert_eq!(
        config["routing"]["rules"][0]["inboundTag"][0],
        "bymevpn-attestation"
    );
    assert_eq!(config["routing"]["rules"][0]["outboundTag"], "proxy");
    assert_eq!(config["outbounds"][0]["tag"], "proxy");
    assert!(add_attestation_http_inbound(&mut config, 38271, "byme", "secret").is_err());
}

#[test]
fn preflight_does_not_create_tun_routes_or_wfp_filters() {
    let mut config = build_tun_config(&session()).unwrap();
    add_attestation_http_inbound(&mut config, 38271, "bymevpn", "unique-password").unwrap();
    let preflight = preflight_attestation_config(&config).unwrap();

    let inbounds = preflight["inbounds"].as_array().unwrap();
    assert_eq!(inbounds.len(), 1);
    assert_eq!(inbounds[0]["protocol"], "http");
    assert_eq!(inbounds[0]["listen"], "127.0.0.1");
    assert_eq!(inbounds[0]["tag"], "bymevpn-attestation");
    assert_eq!(preflight["routing"]["rules"][0]["outboundTag"], "proxy");
    assert!(preflight["outbounds"]
        .as_array()
        .unwrap()
        .iter()
        .any(|outbound| { outbound["tag"] == "proxy" }));
    assert!(preflight
        .to_string()
        .find("autoSystemRoutingTable")
        .is_none());
    assert!(preflight
        .to_string()
        .find("autoSystemWfpBlockLeak")
        .is_none());
    assert_eq!(config["inbounds"][0]["protocol"], "tun");
}

#[cfg(windows)]
#[test]
fn preflight_only_config_is_accepted_by_bundled_windows_xray() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../vendor/runtime/windows-x64/xray.exe");
    let mut config = build_tun_config(&session()).unwrap();
    add_attestation_http_inbound(&mut config, 38271, "bymevpn", "unique-password").unwrap();
    let preflight = preflight_attestation_config(&config).unwrap();
    let path = std::env::temp_dir().join(format!("byme-preflight-{}.json", Uuid::new_v4()));
    std::fs::write(&path, serde_json::to_vec(&preflight).unwrap()).unwrap();
    let result = std::process::Command::new(&root)
        .args(["run", "-test", "-config"])
        .arg(&path)
        .output();
    let _ = std::fs::remove_file(path);
    let output = result.expect("Bundled Windows Xray must be runnable");
    assert!(
        output.status.success(),
        "Xray rejected safe proxy-only preflight config: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn preflight_rejects_missing_authenticated_probe_without_modifying_system() {
    let base = build_tun_config(&session()).unwrap();
    assert!(preflight_attestation_config(&base).is_err());
}

#[cfg(windows)]
#[test]
fn xray_accepts_attested_tun_config_with_local_http_proxy() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../vendor/runtime/windows-x64/xray.exe");
    let mut config = build_tun_config(&session()).unwrap();
    add_attestation_http_inbound(&mut config, 38271, "byme", "random-secret").unwrap();
    let path =
        std::env::temp_dir().join(format!("bymevpn-attestation-{}.json", Uuid::new_v4()));
    std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    let result = std::process::Command::new(&root)
        .args(["run", "-test", "-config"])
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(path);
    assert!(
        result.status.success(),
        "Attestation config failed Xray -test: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(windows)]
#[test]
fn xray_accepts_generated_synthetic_configuration() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../vendor/runtime/windows-x64/xray.exe");
    let path = std::env::temp_dir().join(format!("bymevpn-test-{}.json", Uuid::new_v4()));
    std::fs::write(
        &path,
        serde_json::to_vec(&build_tun_config(&session()).unwrap()).unwrap(),
    )
    .unwrap();
    let result = std::process::Command::new(&root)
        .args(["run", "-test", "-config"])
        .arg(&path)
        .output();
    let _ = std::fs::remove_file(path);
    let output = result.expect("Verified development Xray runtime must be available");
    assert!(
        output.status.success(),
        "Xray rejected the generated test configuration"
    );

    let path_ext =
        std::env::temp_dir().join(format!("bymevpn-test-ext-{}.json", Uuid::new_v4()));
    std::fs::write(
        &path_ext,
        serde_json::to_vec(
            &build_tun_config_ext(&session(), true, "recommended", "cloudflare").unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let result_ext = std::process::Command::new(&root)
        .args(["run", "-test", "-config"])
        .arg(&path_ext)
        .output();
    let _ = std::fs::remove_file(path_ext);
    let output_ext = result_ext.expect("Verified development Xray runtime must be available");
    assert!(
        output_ext.status.success(),
        "Xray rejected the generated extended configuration with RU bypass and ad-block"
    );
}

#[cfg(windows)]
#[test]
fn xray_accepts_android_xhttp_tls_and_hysteria2_profiles() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../vendor/runtime/windows-x64/xray.exe");
    let mut xhttp = session();
    xhttp["security"] = json!("tls");
    xhttp["public_key"] = json!(null);
    xhttp["network"] = json!("xhttp");
    xhttp["transport_path"] = json!("/edge");
    xhttp["transport_host"] = json!("cdn.example.com");
    xhttp["transport_mode"] = json!("stream-up");
    let mut hysteria = session();
    hysteria["protocol"] = json!("hysteria2");
    hysteria["network"] = json!("udp");
    hysteria["security"] = json!("tls");
    hysteria["uuid"] = json!("subscription-auth");
    hysteria["public_key"] = json!("");
    hysteria["encryption"] = json!("salamander");
    hysteria["flow"] = json!("obfuscation-password");

    for (name, config) in [
        ("xhttp", build_tun_config(&xhttp).unwrap()),
        ("hysteria2", build_tun_config(&hysteria).unwrap()),
    ] {
        let path = std::env::temp_dir().join(format!("bymevpn-{name}-{}.json", Uuid::new_v4()));
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let result = std::process::Command::new(&root)
            .args(["run", "-test", "-config"])
            .arg(&path)
            .output();
        let _ = std::fs::remove_file(path);
        let output = result.expect("Verified development Xray runtime must be available");
        assert!(
            output.status.success(),
            "Xray rejected the generated {name} config: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
#[test]
fn android_transport_matrix_grpc_ws_and_httpupgrade_matches_subscription() {
    for (network, security) in [
        ("grpc", "tls"),
        ("grpc", "reality"),
        ("ws", "tls"),
        ("websocket", "tls"),
        ("httpupgrade", "tls"),
        ("ws", "none"),
        ("tcp", "none"),
    ] {
        let mut node = session();
        node["network"] = json!(network);
        node["security"] = json!(security);
        node["flow"] = json!("");
        node["transport_path"] = json!(if network == "grpc" {
            "my-service"
        } else {
            "/cdn"
        });
        node["transport_host"] = json!("proxy.example.com");
        node["transport_mode"] = json!("multi");
        assert!(supports_windows_session(&node), "{network} / {security}");
        let config = build_tun_config(&node).unwrap();
        let stream = &config["outbounds"][0]["streamSettings"];
        match network {
            "grpc" => {
                assert_eq!(stream["grpcSettings"]["serviceName"], "my-service");
                assert_eq!(stream["grpcSettings"]["multiMode"], true);
            }
            "ws" | "websocket" => {
                assert_eq!(stream["network"], "ws");
                assert_eq!(stream["wsSettings"]["path"], "/cdn");
                assert_eq!(stream["wsSettings"]["headers"]["Host"], "proxy.example.com");
            }
            "httpupgrade" => {
                assert_eq!(stream["httpupgradeSettings"]["path"], "/cdn");
                assert_eq!(stream["httpupgradeSettings"]["host"], "proxy.example.com");
            }
            _ => {}
        }
        if security == "none" {
            assert!(stream.get("tlsSettings").is_none());
            assert!(stream.get("realitySettings").is_none());
        }
    }
    let mut invalid = session();
    invalid["network"] = json!("ws");
    assert!(
        !supports_windows_session(&invalid),
        "Android forbids Reality over WS"
    );
    invalid["network"] = json!("httpupgrade");
    assert!(!supports_windows_session(&invalid));
}

#[cfg(windows)]
#[test]
fn xray_accepts_android_grpc_and_ws_transport_configs() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../vendor/runtime/windows-x64/xray.exe");
    for (name, security) in [
        ("grpc", "tls"),
        ("grpc", "reality"),
        ("ws", "tls"),
        ("httpupgrade", "tls"),
    ] {
        let mut node = session();
        node["network"] = json!(name);
        node["security"] = json!(security);
        node["flow"] = json!("");
        node["transport_path"] = json!(if name == "grpc" {
            "grpc-service"
        } else {
            "/edge"
        });
        node["transport_host"] = json!("cdn.example.com");
        let config = build_tun_config(&node).unwrap();
        let path = std::env::temp_dir().join(format!("bymevpn-{name}-{}.json", Uuid::new_v4()));
        std::fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
        let result = std::process::Command::new(&root)
            .args(["run", "-test", "-config"])
            .arg(&path)
            .output();
        let _ = std::fs::remove_file(path);
        let output = result.expect("Verified Xray binary required for transport acceptance");
        assert!(
            output.status.success(),
            "Xray rejected {name}/{security}; stdout: {}; stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }
}

#[test]
fn split_tunnel_rule_precedes_every_other_route() {
    let apps = vec![
        "C:\\Program Files\\Discord\\Discord.exe".to_string(),
        "C:\\Program Files\\Steam\\steam.exe".to_string(),
    ];
    let config =
        build_tun_config_split(&session(), true, "recommended", "cloudflare", &apps, true)
            .unwrap();
    let rules = config["routing"]["rules"].as_array().unwrap();
    assert_eq!(rules[0]["type"], "field");
    assert_eq!(rules[0]["outboundTag"], "direct");
    assert_eq!(
        rules[0]["process"],
        json!([
            "C:\\Program Files\\Discord\\Discord.exe",
            "C:\\Program Files\\Steam\\steam.exe"
        ])
    );
    // DNS interception and the RU bypass still follow the exclusion rule.
    assert_eq!(rules[1]["port"], "53");
    assert!(rules
        .iter()
        .any(|rule| rule["domain"][0] == json!("geosite:category-ru")));
    // Android parity: Russian names first, then Russian addresses. The
    // address rule is what matches on TUN traffic, so a build without it
    // stopped opening Russian sites altogether.
    assert!(rules.iter().any(
        |rule| rule["ip"] == json!(["geoip:ru"]) && rule["outboundTag"] == json!("direct")
    ));
    let domain_index = rules
        .iter()
        .position(|rule| rule["domain"][0] == json!("geosite:category-ru"))
        .expect("RU domain rule must stay");
    let address_index = rules
        .iter()
        .position(|rule| rule["ip"] == json!(["geoip:ru"]))
        .expect("RU address rule must stay");
    assert!(domain_index < address_index);
    // The name rules can only fire when the core reads the name: the TUN
    // inbound sniffs it for routing and keeps the dialled address.
    assert_eq!(config["inbounds"][0]["sniffing"]["enabled"], true);
    assert_eq!(config["inbounds"][0]["sniffing"]["routeOnly"], true);
    assert_eq!(
        config["inbounds"][0]["sniffing"]["destOverride"],
        json!(["http", "tls", "quic"])
    );
}

#[test]
fn split_tunnel_rule_ignores_invalid_and_duplicate_paths() {
    let apps = vec![
        "C:\\Apps\\One.exe".to_string(),
        "c:\\apps\\one.EXE".to_string(),
        "One.exe".to_string(),
        "C:\\Apps\\One.txt".to_string(),
        "relative\\Two.exe".to_string(),
        "C:\\Apps\\bad\n.exe".to_string(),
        "  C:\\Apps\\Two.exe  ".to_string(),
    ];
    let config =
        build_tun_config_split(&session(), false, "none", "cloudflare", &apps, true).unwrap();
    assert_eq!(
        config["routing"]["rules"][0]["process"],
        json!(["C:\\Apps\\One.exe", "C:\\Apps\\Two.exe"])
    );
}

#[test]
fn empty_split_tunnel_keeps_the_dns_rule_first() {
    let config =
        build_tun_config_split(&session(), false, "none", "cloudflare", &[], true).unwrap();
    assert_eq!(config["routing"]["rules"][0]["port"], "53");
    assert!(config["routing"]["rules"][0]["process"].is_null());
    assert_eq!(
        build_tun_config_ext(&session(), false, "none", "cloudflare").unwrap(),
        config
    );
}

fn rule_index(config: &Value, predicate: impl Fn(&Value) -> bool) -> Option<usize> {
    config["routing"]["rules"]
        .as_array()?
        .iter()
        .position(|rule| predicate(rule))
}

#[test]
fn meta_traffic_is_proxied_before_the_russian_address_bypass() {
    let config = build_tun_config_ext(&session(), true, "none", "cloudflare").unwrap();
    let rules = config["routing"]["rules"].as_array().unwrap();
    let meta = rule_index(&config, |rule| {
        rule["domain"]
            .as_array()
            .is_some_and(|names| names.iter().any(|name| name == "geosite:instagram"))
    })
    .expect("a Meta routing rule must exist");
    let russian_ip = rule_index(&config, |rule| {
        rule["ip"]
            .as_array()
            .is_some_and(|ips| ips.iter().any(|ip| ip == "geoip:ru"))
    })
    .expect("the Russian bypass rule must exist");
    assert!(meta < russian_ip);
    assert_eq!(rules[meta]["outboundTag"], "proxy");
    assert_eq!(
        rules[meta]["domain"],
        json!([
            "geosite:instagram",
            "geosite:facebook",
            "domain:instagram.com",
            "domain:cdninstagram.com",
            "domain:fbcdn.net"
        ])
    );
}

#[test]
fn quic_is_blocked_ahead_of_the_proxy_catch_all() {
    let config = build_tun_config_ext(&session(), true, "none", "cloudflare").unwrap();
    let rules = config["routing"]["rules"].as_array().unwrap();
    let quic = rule_index(&config, |rule| {
        rule["network"] == "udp" && rule["port"] == "443"
    })
    .expect("QUIC must be blocked");
    let catch_all = rule_index(&config, |rule| {
        rule["network"] == "tcp,udp" && rule["outboundTag"] == "proxy"
    })
    .expect("the proxy catch-all must be explicit");
    assert!(quic < catch_all);
    assert_eq!(rules[quic]["outboundTag"], "block");
    // Every bypass rule stays ahead of the block, so a site that leaves
    // directly keeps its own transport.
    let russian_ip = rule_index(&config, |rule| {
        rule["ip"]
            .as_array()
            .is_some_and(|ips| ips.iter().any(|ip| ip == "geoip:ru"))
    })
    .unwrap();
    assert!(russian_ip < quic);

    let without_quic =
        build_tun_config_split(&session(), true, "none", "cloudflare", &[], false).unwrap();
    assert!(rule_index(&without_quic, |rule| {
        rule["network"] == "udp" && rule["port"] == "443"
    })
    .is_none());
}

#[test]
fn russian_direct_domains_match_the_android_financial_and_country_list() {
    for domain in [
        "domain:sberbank.com",
        "domain:tinkoff.com",
        "domain:tbank.tech",
        "domain:vtb.com",
        "domain:alfabank.com",
        "domain:moex.com",
        "domain:spbexchange.com",
        "domain:moscow",
        "domain:xn--80adxhks",
        "domain:xn--p1acf",
    ] {
        assert!(
            RU_DOMAINS.contains(&domain),
            "missing Android direct route: {domain}"
        );
    }
}

#[test]
fn ads_are_blocked_on_every_profile_by_default() {
    for country in ["cloudflare", "adguard", "google"] {
        let config = build_tun_config_ext(&session(), true, "recommended", country).unwrap();
        let ads = rule_index(&config, |rule| {
            rule["domain"].as_array().is_some_and(|names| {
                names.iter().any(|name| name == "geosite:category-ads-all")
            })
        })
        .expect("ad blocking must be on by default");
        assert_eq!(config["routing"]["rules"][ads]["outboundTag"], "block");
    }
    let off = build_tun_config_ext(&session(), true, "none", "cloudflare").unwrap();
    assert!(rule_index(&off, |rule| {
        rule["domain"]
            .as_array()
            .is_some_and(|names| names.iter().any(|name| name == "geosite:category-ads-all"))
    })
    .is_none());
}

#[test]
fn xhttp_carries_mux_keepalive_and_only_bounded_session_overrides() {
    let mut xhttp = session();
    xhttp["security"] = json!("tls");
    xhttp["public_key"] = json!(null);
    xhttp["network"] = json!("xhttp");
    let config = build_tun_config(&xhttp).unwrap();
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["xhttpSettings"]["xmux"],
        json!({"hKeepAlivePeriod": 30})
    );

    xhttp["transport_extra"] = json!({
        "xmux": {
            "hKeepAlivePeriod": 45,
            "maxConcurrency": 4,
            // Out of range and unknown fields never reach the core.
            "maxConnections": 100000,
            "downloadSettings": {"xver": 1}
        },
        "arbitrary": "ignored"
    });
    let config = build_tun_config(&xhttp).unwrap();
    assert_eq!(
        config["outbounds"][0]["streamSettings"]["xhttpSettings"]["xmux"],
        json!({"hKeepAlivePeriod": 45, "maxConcurrency": 4})
    );
    // A non-XHTTP transport never gains mux settings.
    let tcp = build_tun_config(&session()).unwrap();
    assert!(tcp["outbounds"][0]["streamSettings"]
        .get("xhttpSettings")
        .is_none());
}
}
