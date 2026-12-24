//! Preparation of the validated tunnel description into an Xray config.
//!
//! Wire validation lives with the protocol types. This module owns only the
//! transformation from a valid request to the config and preflight artifacts.

use serde_json::Value;

use crate::protocol::{Endpoint, TunnelSpec};
use crate::tunnel::config;

pub use crate::protocol::{
    check_tunnel_spec as check_wire, MAX_PROBE_PASSWORD, MAX_SESSION_BYTES, MAX_SPLIT_APPS,
    MIN_PROBE_PASSWORD,
};

/// The user options that shape the tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub bypass_ru: bool,
    pub ad_block: String,
    pub dns_mode: String,
    pub split_apps: Vec<String>,
}

/// A tunnel description that passed every check and has a built configuration.
pub struct Prepared {
    pub endpoint: Endpoint,
    pub settings: Settings,
    pub config: Value,
    pub preflight: Value,
}

/// Builds the tunnel configuration and its TUN-free preflight twin.
pub fn prepare(spec: &TunnelSpec) -> Result<Prepared, String> {
    check_wire(spec)?;
    let endpoint = Endpoint::parse(&spec.endpoint_host, spec.endpoint_port)
        .map_err(|_| "Приложение передало недопустимые настройки VPN.".to_string())?;
    let settings = Settings {
        bypass_ru: spec.bypass_ru,
        ad_block: spec.ad_block.clone(),
        dns_mode: spec.dns_mode.clone(),
        split_apps: spec
            .split_apps
            .iter()
            .map(|app| app.trim().to_string())
            .filter(|app| !app.is_empty())
            .collect(),
    };
    // The session the backend returned is used as-is; the builder rejects
    // anything it does not understand instead of passing it to the core.
    let mut built = config::build_tun_config_split(
        &spec.session,
        settings.bypass_ru,
        &settings.ad_block,
        &settings.dns_mode,
        &settings.split_apps,
    )?;
    config::enforce_tun_invariants(&built)?;
    config::add_attestation_http_inbound(
        &mut built,
        spec.probe_port,
        "bymevpn",
        &spec.probe_password,
    )?;
    config::enforce_invariants(&built)?;
    let preflight = config::preflight_attestation_config(&built)?;
    Ok(Prepared {
        endpoint,
        settings,
        config: built,
        preflight,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec() -> TunnelSpec {
        TunnelSpec {
            endpoint_host: "192.0.2.10".to_string(),
            endpoint_port: 443,
            bypass_ru: true,
            ad_block: "none".to_string(),
            dns_mode: "cloudflare".to_string(),
            split_apps: Vec::new(),
            session: json!({
                "protocol": "vless",
                "server": "192.0.2.10",
                "port": 443,
                "uuid": "11111111-1111-4111-8111-111111111111",
                "security": "reality",
                "network": "tcp",
                "server_name": "example.com",
                "public_key": "SBX7n2hbtMbjO9M7C7C0W2G05gqMCJUQ9mS9nDqO3Sk",
                "short_id": "ab12"
            }),
            probe_port: 40_000,
            probe_password: "0123456789abcdef0123456789abcdef".to_string(),
            kill_switch: true,
        }
    }

    #[test]
    fn a_normal_session_prepares_a_tunnel_and_a_preflight() {
        let prepared = prepare(&spec()).expect("a real session must build");
        assert_eq!(prepared.endpoint.host, "192.0.2.10");
        let inbounds = prepared.config["inbounds"].as_array().unwrap();
        assert_eq!(inbounds.len(), 2);
        assert!(inbounds.iter().any(|i| i["protocol"] == "tun"));
        let probe = inbounds
            .iter()
            .find(|i| i["tag"] == "bymevpn-attestation")
            .expect("attestation inbound");
        assert_eq!(probe["listen"], "127.0.0.1");
        assert_eq!(probe["port"], 40_000);
        let preflight_inbounds = prepared.preflight["inbounds"].as_array().unwrap();
        assert_eq!(preflight_inbounds.len(), 1);
        assert_eq!(preflight_inbounds[0]["protocol"], "http");
    }

    #[test]
    fn options_outside_the_known_set_are_refused() {
        let mut bad = spec();
        bad.dns_mode = "8.8.8.8; rm -rf".to_string();
        assert!(prepare(&bad).is_err());
        let mut bad = spec();
        bad.ad_block = "everything".to_string();
        assert!(prepare(&bad).is_err());
    }

    #[test]
    fn oversized_or_malformed_sessions_are_refused() {
        let mut big = spec();
        big.session = json!({ "server": "x".repeat(MAX_SESSION_BYTES) });
        assert!(prepare(&big).is_err());
        let mut text = spec();
        text.session = json!("not an object");
        assert!(prepare(&text).is_err());
        let mut nul = spec();
        nul.session = json!({ "server": "192.0.2.10\\u{0}" });
        assert!(prepare(&nul).is_err());
    }

    #[test]
    fn weak_probe_credentials_are_refused() {
        let mut short = spec();
        short.probe_password = "short".to_string();
        assert!(prepare(&short).is_err());
        let mut spaced = spec();
        spaced.probe_password = "abcd efgh ijkl mnop".to_string();
        assert!(prepare(&spaced).is_err());
        let mut zero_port = spec();
        zero_port.probe_port = 0;
        assert!(prepare(&zero_port).is_err());
    }

    #[test]
    fn an_endpoint_that_is_not_a_host_is_refused() {
        let mut bad = spec();
        bad.endpoint_host = "https://example.com/x".to_string();
        assert!(prepare(&bad).is_err());
        let mut zero = spec();
        zero.endpoint_port = 0;
        assert!(prepare(&zero).is_err());
    }

    #[test]
    fn split_tunnel_entries_are_trimmed_and_bounded() {
        let mut many = spec();
        many.split_apps = (0..MAX_SPLIT_APPS + 1)
            .map(|index| format!("C:\\Apps\\app{index}.exe"))
            .collect();
        assert!(prepare(&many).is_err());
        let mut control = spec();
        control.split_apps = vec!["C:\\Apps\\bad\\n.exe".to_string()];
        assert!(prepare(&control).is_err());
    }
}
