use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Value};
use uuid::Uuid;

/// Names that bypass the tunnel, the same set the Android client sends: the
/// Russian segment, the government list, the country TLDs and the state
/// services host. Used both to answer Russian names from a Russian resolver
/// and to route them direct.
/// Meta services (Instagram, Facebook, WhatsApp) must reach the tunnel by name.
///
/// Part of Meta's address space is announced from Russian ranges, so the
/// address rule below sent it direct and Instagram stalled on a host that does
/// not answer there. The names are pinned explicitly as well as by geosite,
/// because a geosite update can drop an entry and quietly restore the failure.
const META_DOMAINS: [&str; 5] = [
    "geosite:instagram",
    "geosite:facebook",
    "domain:instagram.com",
    "domain:cdninstagram.com",
    "domain:fbcdn.net",
];

const RU_DOMAINS: [&str; 20] = [
    "geosite:category-ru",
    "geosite:category-gov-ru",
    "domain:ru",
    "domain:xn--p1ai",
    "domain:su",
    "domain:moscow",
    "domain:xn--80adxhks",
    "domain:xn--p1acf",
    "domain:sberbank.com",
    "domain:tinkoff.com",
    "domain:tbank.tech",
    "domain:vtb.com",
    "domain:alfabank.com",
    "domain:moex.com",
    "domain:spbexchange.com",
    "domain:gosuslugi.ru",
    "domain:yandex.net",
    "domain:vk.com",
    "domain:mail.ru",
    "domain:mos.ru",
];

fn text<'a>(value: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| {
        value
            .get(*name)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    })
}

fn valid_host(host: &str) -> bool {
    if host.contains(['/', '@', '?', '#', ' ', '\\']) {
        return false;
    }
    if host.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    url::Url::parse(&format!("https://{host}"))
        .is_ok_and(|url| url.host_str().is_some() && url.port().is_none())
}

fn valid_vless_encryption(value: &str) -> bool {
    if value == "none" {
        return true;
    }
    if value.len() > 8192
        || !value.is_ascii()
        || value
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return false;
    }
    let mut blocks = value.split('.');
    if blocks.next() != Some("mlkem768x25519plus")
        || !matches!(blocks.next(), Some("native" | "xorpub" | "random"))
        || !matches!(blocks.next(), Some("1rtt" | "0rtt"))
    {
        return false;
    }

    let mut has_key = false;
    let mut padding_blocks = 0;
    for block in blocks {
        if block.len() >= 20 {
            if has_key
                || !URL_SAFE_NO_PAD
                    .decode(block)
                    .is_ok_and(|key| matches!(key.len(), 32 | 1184))
            {
                return false;
            }
            has_key = true;
        } else {
            if has_key {
                return false;
            }
            let mut range = block.split('-');
            let Some(probability) = range.next().and_then(|part| part.parse::<u32>().ok()) else {
                return false;
            };
            let Some(minimum) = range.next().and_then(|part| part.parse::<u32>().ok()) else {
                return false;
            };
            let Some(maximum) = range.next().and_then(|part| part.parse::<u32>().ok()) else {
                return false;
            };
            if range.next().is_some() || probability > 100 || minimum > maximum || maximum > 65_535
            {
                return false;
            }
            if padding_blocks == 0 && (probability != 100 || minimum == 0) {
                return false;
            }
            padding_blocks += 1;
        }
    }
    has_key && (padding_blocks == 0 || padding_blocks % 2 == 1)
}

fn session_alpn(session: &Value) -> Result<Option<Vec<String>>, String> {
    let entries: Vec<&str> = match session.get("alpn") {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::String(value)) => value.split(',').collect(),
        Some(Value::Array(values)) => values
            .iter()
            .map(|value| value.as_str().ok_or("Сервер вернул некорректный TLS ALPN."))
            .collect::<Result<_, _>>()?,
        _ => return Err("Сервер вернул некорректный TLS ALPN.".into()),
    };
    let protocols: Vec<String> = entries
        .into_iter()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .collect();
    if protocols.len() > 16
        || protocols.iter().any(|value| {
            value.len() > 255 || !value.is_ascii() || value.bytes().any(|b| b.is_ascii_control())
        })
    {
        return Err("Сервер вернул некорректный TLS ALPN.".into());
    }
    Ok((!protocols.is_empty()).then_some(protocols))
}

#[allow(dead_code)]
pub fn build_tun_config(session: &Value) -> Result<Value, String> {
    build_tun_config_ext(session, false, "none", "cloudflare")
}

pub fn build_tun_config_ext(
    session: &Value,
    bypass_ru: bool,
    ad_block: &str,
    dns_mode: &str,
) -> Result<Value, String> {
    build_tun_config_split(session, bypass_ru, ad_block, dns_mode, &[], true)
}

/// XHTTP multiplexing settings Xray accepts, with the bounds a server may ask
/// for. Only these names are read from a session, each as a plain integer, so a
/// session can tune its own multiplexing without ever supplying a document the
/// core would parse.
const XMUX_LIMITS: [(&str, u64, u64); 6] = [
    ("hKeepAlivePeriod", 1, 3600),
    ("hMaxRequestTimes", 1, 1000),
    ("hMaxReusableSecs", 1, 3600),
    ("maxConcurrency", 1, 256),
    ("maxConnections", 1, 256),
    ("cMaxReuseTimes", 1, 1000),
];

/// `xmux` block for an XHTTP transport.
///
/// A mobile link tears down idle connections aggressively, so the default
/// keep-alive is short enough to look idle: 30 seconds keeps the multiplexed
/// stream warm across a screen lock or a handover between cells. A session may
/// lower or raise the documented fields, and anything outside its bound is
/// ignored rather than passed through.
fn xmux_settings(session: &Value) -> Value {
    let mut xmux = json!({"hKeepAlivePeriod": 30});
    let supplied = session
        .get("transport_extra")
        .and_then(|extra| extra.get("xmux"))
        .and_then(Value::as_object);
    if let Some(supplied) = supplied {
        for (name, minimum, maximum) in XMUX_LIMITS {
            let Some(value) = supplied.get(name).and_then(Value::as_u64) else {
                continue;
            };
            if (minimum..=maximum).contains(&value) {
                xmux[name] = json!(value);
            }
        }
    }
    xmux
}

/// Split tunneling rule for excluded Windows applications.
///
/// Xray resolves the owning process of every connection captured by the TUN
/// inbound, so a `process` field rule with absolute executable paths sends the
/// selected programs to the physical adapter. The rule is prepended: an
/// excluded app must not be captured by the port-53 DNS interception or by the
/// RU/LAN bypass rules first.
fn split_tunnel_process_rule(apps: &[String]) -> Option<Value> {
    const MAX_PROCESSES: usize = 256;
    let mut processes: Vec<String> = Vec::new();
    for app in apps.iter().take(MAX_PROCESSES) {
        let path = app.trim();
        if path.len() < 4 || path.len() > 260 || path.chars().any(|c| c.is_control()) {
            continue;
        }
        let bytes = path.as_bytes();
        // Only absolute Windows paths: a bare image name would match unrelated
        // programs that share it.
        if bytes[1] != b':' || bytes[2] != b'\\' || !path.to_ascii_lowercase().ends_with(".exe") {
            continue;
        }
        if processes
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(path))
        {
            continue;
        }
        processes.push(path.to_string());
    }
    (!processes.is_empty()).then(|| {
        json!({
            "type": "field",
            "process": processes,
            "outboundTag": "direct"
        })
    })
}

/// Same tunnel configuration plus the applications that bypass the VPN.
/// `bypass_ru`, ad blocking and DNS stay unchanged; only the exclusions differ.
pub fn build_tun_config_split(
    session: &Value,
    bypass_ru: bool,
    ad_block: &str,
    dns_mode: &str,
    split_apps: &[String],
    quic_block: bool,
) -> Result<Value, String> {
    let protocol = text(session, &["protocol"])
        .unwrap_or("vless")
        .to_ascii_lowercase();
    let is_hysteria = matches!(protocol.as_str(), "hysteria2" | "hy2");
    let security = text(session, &["security"])
        .unwrap_or(if is_hysteria { "tls" } else { "reality" })
        .to_ascii_lowercase();
    let network = text(session, &["network"])
        .unwrap_or(if is_hysteria { "udp" } else { "tcp" })
        .to_ascii_lowercase();
    let host = text(session, &["server", "endpoint", "address"])
        .filter(|s| valid_host(s))
        .ok_or("Сервер вернул некорректный адрес VPN.")?;
    let sni = text(session, &["server_name", "serverName", "sni"])
        .or_else(|| is_hysteria.then_some(host));
    if sni.is_some_and(|name| !valid_host(name)) || (security == "reality" && sni.is_none()) {
        return Err("Сервер не вернул корректное имя TLS.".into());
    }
    let port = session
        .get("port")
        .and_then(|port| {
            port.as_u64()
                .or_else(|| port.as_str().and_then(|value| value.parse::<u64>().ok()))
        })
        .unwrap_or(0);
    if !(1..=65535).contains(&port) {
        return Err("Сервер вернул некорректный порт VPN.".into());
    }
    let fingerprint = text(session, &["fingerprint"]).unwrap_or(
        if matches!(protocol.as_str(), "hysteria2" | "hy2") {
            "firefox"
        } else {
            "chrome"
        },
    );
    let alpn = session_alpn(session)?;

    let proxy_outbound = match protocol.as_str() {
        "vless" => {
            // Match Android XrayConfigGenerator: transport support is one
            // boundary decision, not a different list in each UI/API layer.
            let transport = match network.as_str() {
                "tcp" | "raw" => "tcp",
                "grpc" => "grpc",
                "xhttp" => "xhttp",
                "ws" | "websocket" => "ws",
                "httpupgrade" => "httpupgrade",
                _ => return Err("Сервер использует неподдерживаемый транспорт VLESS.".into()),
            };
            if !matches!(security.as_str(), "reality" | "tls" | "none")
                || (security == "reality" && !matches!(transport, "tcp" | "grpc" | "xhttp"))
            {
                return Err(
                    "Сервер использует неподдерживаемую комбинацию транспорта и защиты.".into(),
                );
            }
            let id = text(session, &["uuid", "id"])
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or("Сервер вернул некорректный идентификатор VPN.")?;
            // Match the Android API parser: an omitted flow is empty. Inferring
            // Vision can make an otherwise valid server reject the connection.
            let flow = session.get("flow").and_then(Value::as_str).unwrap_or("");
            if !flow.is_empty() && flow != "xtls-rprx-vision" {
                return Err("Сервер использует неподдерживаемый режим VLESS.".into());
            }
            // Preserve Android's current Xray VLESS Encryption field. Validate
            // its public parameter shape before passing it to the pinned core;
            // never silently downgrade it to "none".
            let encryption = text(session, &["encryption"]).unwrap_or("none");
            if !valid_vless_encryption(encryption) {
                return Err("Сервер использует неподдерживаемое шифрование VLESS.".into());
            }
            let mut user = json!({"id": id.to_string(), "encryption": encryption});
            if !flow.is_empty() {
                user["flow"] = json!(flow);
            }
            let mut stream_settings = json!({
                "network": transport,
                "security": security,
            });
            if transport == "grpc" {
                let mut grpc = json!({"serviceName": text(session, &["serviceName", "service_name", "transport_path", "path"]).unwrap_or("")});
                if text(session, &["mode", "transport_mode"])
                    .is_some_and(|mode| mode.eq_ignore_ascii_case("multi"))
                {
                    grpc["multiMode"] = json!(true);
                }
                stream_settings["grpcSettings"] = grpc;
            }
            if transport == "ws" {
                let mut ws = json!({});
                if let Some(path) = text(
                    session,
                    &["serviceName", "service_name", "transport_path", "path"],
                ) {
                    ws["path"] = json!(path);
                }
                if let Some(host) = text(session, &["host", "transport_host"]) {
                    ws["headers"] = json!({"Host": host});
                }
                stream_settings["wsSettings"] = ws;
            }
            if transport == "httpupgrade" {
                let mut upgrade = json!({});
                if let Some(path) = text(
                    session,
                    &["serviceName", "service_name", "transport_path", "path"],
                ) {
                    upgrade["path"] = json!(path);
                }
                if let Some(host) = text(session, &["host", "transport_host"]) {
                    upgrade["host"] = json!(host);
                }
                stream_settings["httpupgradeSettings"] = upgrade;
            }
            if transport == "xhttp" {
                let mut settings = json!({});
                for (field, aliases) in [
                    (
                        "path",
                        &["serviceName", "service_name", "transport_path", "path"][..],
                    ),
                    ("host", &["host", "transport_host"][..]),
                    ("mode", &["mode", "transport_mode"][..]),
                ] {
                    if let Some(value) = text(session, aliases) {
                        settings[field] = json!(value);
                    }
                }
                settings["xmux"] = xmux_settings(session);
                stream_settings["xhttpSettings"] = settings;
            }
            if security == "reality" {
                let key = text(session, &["public_key", "server_public_key"])
                    .filter(|key| {
                        URL_SAFE_NO_PAD
                            .decode(key)
                            .is_ok_and(|bytes| bytes.len() == 32)
                    })
                    .ok_or("Сервер вернул некорректный ключ Reality.")?;
                let short_id = text(session, &["short_id"]).unwrap_or("");
                if short_id.len() > 16
                    || !short_id.len().is_multiple_of(2)
                    || !short_id.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err("Сервер вернул некорректный Reality short ID.".into());
                }
                stream_settings["realitySettings"] = json!({
                    "fingerprint": fingerprint,
                    "serverName": sni.ok_or("Сервер не вернул корректное имя TLS.")?,
                    "publicKey": key,
                    "shortId": short_id
                });
            } else if security == "tls" {
                let mut tls_settings = json!({"fingerprint": fingerprint});
                if let Some(name) = sni {
                    tls_settings["serverName"] = json!(name);
                }
                if let Some(values) = alpn.as_ref() {
                    tls_settings["alpn"] = json!(values);
                }
                stream_settings["tlsSettings"] = tls_settings;
            }
            json!({
                "tag": "proxy",
                "protocol": "vless",
                "settings": {"vnext": [{
                    "address": host,
                    "port": port,
                    "users": [user]
                }]},
                "streamSettings": stream_settings
            })
        }
        "hysteria2" | "hy2" => {
            if security != "tls" || !matches!(network.as_str(), "udp" | "hysteria") {
                return Err("Некорректные параметры Hysteria 2.".into());
            }
            let auth = text(session, &["uuid", "id", "password", "auth"])
                .ok_or("Сервер не вернул пароль Hysteria 2.")?;
            let obfuscation = text(session, &["encryption", "obfs"])
                .unwrap_or("")
                .to_ascii_lowercase();
            let obfuscation_password =
                text(session, &["flow", "obfs_password", "obfs-password"]).unwrap_or("");
            if !obfuscation.is_empty() && obfuscation != "salamander" {
                return Err("Сервер использует неизвестную обфускацию Hysteria 2.".into());
            }
            if obfuscation == "salamander" && obfuscation_password.is_empty() {
                return Err("Сервер не вернул пароль обфускации Hysteria 2.".into());
            }
            let mut tls_settings = json!({
                "fingerprint": fingerprint,
                "alpn": alpn.unwrap_or_else(|| vec!["h3".to_string()])
            });
            if let Some(name) = sni {
                tls_settings["serverName"] = json!(name);
            }
            let mut stream_settings = json!({
                "network": "hysteria",
                "security": "tls",
                "hysteriaSettings": {"version": 2, "auth": auth},
                "tlsSettings": tls_settings
            });
            if obfuscation == "salamander" {
                stream_settings["finalmask"] = json!({
                    "udp": [{"type": "salamander", "settings": {"password": obfuscation_password}}]
                });
            }
            json!({
                "tag": "proxy",
                "protocol": "hysteria",
                "settings": {"version": 2, "address": host, "port": port},
                "streamSettings": stream_settings
            })
        }
        _ => return Err("Сервер использует пока не поддерживаемый протокол Windows.".into()),
    };

    let dns_servers = match dns_mode {
        "cloudflare" => ["1.1.1.1", "1.0.0.1"],
        "adguard" => ["94.140.14.14", "94.140.15.15"],
        "google" => ["8.8.8.8", "8.8.4.4"],
        _ => return Err("Неизвестный DNS-провайдер.".into()),
    };

    // A Russian name must be answered by a Russian resolver, reached directly.
    // The resolver in the tunnel answers from the exit country, so it hands back
    // the CDN edge nearest the exit rather than the nearest Russian one; that
    // address is not in `geoip:ru`, the address rule stops matching, and the
    // site is carried through the tunnel, where many Russian sites refuse to
    // serve. Windows' DNS leak filters exempt Xray's own queries, so this one
    // leaves through the physical adapter.
    // Two Russian resolvers are configured: if the primary (Yandex) is
    // unreachable, Xray falls back to the secondary instead of leaving the
    // name unresolved. `skipFallback` is intentionally omitted so fallback is
    // allowed.
    const RU_DNS: &str = "77.88.8.8";
    const RU_DNS_SECONDARY: &str = "77.88.8.1";
    let mut dns_entries: Vec<Value> = Vec::new();
    if bypass_ru {
        dns_entries.push(json!({
            "address": RU_DNS,
            "domains": RU_DOMAINS
        }));
        dns_entries.push(json!({
            "address": RU_DNS_SECONDARY,
            "domains": RU_DOMAINS
        }));
    }
    dns_entries.extend(dns_servers.iter().map(|server| json!(server)));

    let mut rules = Vec::new();

    // Split tunneling runs first so excluded applications leave through the
    // physical adapter even when they resolve DNS or use a bypassed RU host.
    if let Some(rule) = split_tunnel_process_rule(split_apps) {
        rules.push(rule);
    }

    // Windows routes DNS through the virtual TUN adapter. Intercept port 53
    // before any RU/LAN bypass rule; otherwise the WFP DNS leak blocker can
    // leave the OS resolver unreachable or send DNS outside the proxy.
    rules.push(json!({
        "type": "field",
        "inboundTag": ["tun"],
        "port": "53",
        "network": "tcp,udp",
        "outboundTag": "dns-out"
    }));
    if bypass_ru {
        // Ahead of the rule below, which sends every other lookup into the
        // tunnel: the Russian resolver must answer from the customer's own
        // country, not from the exit.
        rules.push(json!({
            "type": "field",
            "ip": [format!("{RU_DNS}/32"), format!("{RU_DNS_SECONDARY}/32")],
            "outboundTag": "direct"
        }));
    }
    // Built-in DNS lookups must go via the encrypted proxy rather than
    // matching geolocation bypass rules for their upstream resolver IPs.
    rules.push(json!({
        "type": "field",
        "inboundTag": ["bymevpn-dns-query"],
        "outboundTag": "proxy"
    }));

    // 1. Anti-recursion: exclude VPN server host from tunnel to prevent routing loops
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        rules.push(json!({
            "type": "field",
            "ip": [format!("{ip}/{}", if ip.is_ipv4() { 32 } else { 128 })],
            "outboundTag": "direct"
        }));
    } else {
        rules.push(json!({
            "type": "field",
            "domain": [format!("full:{host}")],
            "outboundTag": "direct"
        }));
    }

    // 2. Local/private network bypass
    rules.push(json!({
        "type": "field",
        "ip": ["geoip:private"],
        "outboundTag": "direct"
    }));

    if ad_block == "basic" || ad_block == "recommended" {
        rules.push(json!({
            "type": "field",
            "domain": ["geosite:category-ads-all"],
            "outboundTag": "block"
        }));
    }

    // Meta before the Russian bypass. Part of Instagram's address space is
    // announced from Russian ranges, so the address rule below claimed it for
    // `direct` and the app stalled on a host that does not answer there. A name
    // rule decides before any address rule, so it is enough to place it here.
    rules.push(json!({
        "type": "field",
        "domain": META_DOMAINS,
        "outboundTag": "proxy"
    }));

    if bypass_ru {
        // The same two rules the Android client uses, because that is the
        // configuration customers confirm works. TUN carries addresses, not
        // names, so the address rule is the one that actually matches: dropping
        // it (an attempt to keep foreign sites on Russian addresses inside the
        // tunnel) removed every Russian site from the matching set at once and
        // they all started going through the proxy and failing to open. The
        // domain lists stay first so a name, when the core does have one, still
        // decides before the address does.
        rules.push(json!({
            "type": "field",
            "domain": RU_DOMAINS,
            "outboundTag": "direct"
        }));
        rules.push(json!({
            "type": "field",
            "ip": ["geoip:ru"],
            "outboundTag": "direct"
        }));
    }

    // QUIC is blocked only for traffic that would otherwise be proxied: it sits
    // after every bypass rule so a direct site keeps its own transport. Inside
    // the tunnel Chrome, Edge and Yandex fall back to HTTP/3 on UDP 443, which
    // many exits drop or rate-limit; the browser then waits for the QUIC
    // timeout before retrying over TCP, and a page that should open at once
    // stalls for seconds (Instagram and YouTube are the visible cases).
    // Blocking the datagram makes the fallback immediate.
    if quic_block {
        rules.push(json!({
            "type": "field",
            "network": "udp",
            "port": "443",
            "outboundTag": "block"
        }));
    }
    // Explicit catch-all, so the QUIC rule provably sits ahead of the outbound
    // every other connection uses instead of relying on the default outbound.
    rules.push(json!({
        "type": "field",
        "network": "tcp,udp",
        "outboundTag": "proxy"
    }));

    Ok(json!({
        "log": {"loglevel": "warning"},
        "dns": {
            "servers": dns_entries,
            // Android parity: asking only for IPv4 keeps a broken IPv6 path
            // from adding a second, unanswered lookup to every page load.
            "queryStrategy": "UseIPv4",
            "tag": "bymevpn-dns-query"
        },
        "inbounds": [{
            "tag": "tun",
            "protocol": "tun",
            // Names, never addresses: TUN traffic is addressed by IP, so the
            // Russian domain rules can only match when the core reads the
            // name. `routeOnly` keeps the address the system actually dials.
            "sniffing": {
                "enabled": true,
                "destOverride": ["http", "tls", "quic"],
                "routeOnly": true
            },
            "settings": {
                "name": "ByMeVPN",
                "mtu": 1500,
                // Explicitly route both IP families through TUN. Otherwise
                // "misconfigtun" blocks IPv6 and dual-stack HTTP/DNS probes
                // can fail while IPv4 is otherwise connected.
                "gateway": ["172.31.255.1/30", "fd30:31:255::1/64"],
                "dns": dns_servers,
                "autoSystemRoutingTable": ["0.0.0.0/0", "::/0"],
                "autoOutboundsInterface": "auto",
                "autoSystemWfpBlockLeak": ["dns", "misconfigtun"]
            }
        }],
        "outbounds": [
            proxy_outbound,
            {
                "tag": "direct",
                "protocol": "freedom"
            },
            {
                "tag": "block",
                "protocol": "blackhole"
            },
            {
                "tag": "dns-out",
                "protocol": "dns"
            }
        ],
        "routing": {
            "domainStrategy": "IPIfNonMatch",
            "rules": rules
        }
    }))
}

/// A one-session, authenticated HTTP CONNECT listener proves whether the
/// selected Xray outbound can reach the internet independently of Windows
/// TUN routing. It never listens on a LAN address or becomes a default system
/// proxy. Caller supplies a fresh loopback port and per-session credentials.
pub fn add_attestation_http_inbound(
    config: &mut Value,
    port: u16,
    user: &str,
    password: &str,
) -> Result<(), String> {
    if port == 0
        || user.is_empty()
        || password.is_empty()
        || config["inbounds"].as_array().is_none()
        || config["routing"]["rules"].as_array().is_none()
    {
        return Err("Невозможно создать защищённый локальный тест VPN.".into());
    }
    let inbounds = config["inbounds"].as_array_mut().unwrap();
    if inbounds.iter().any(|inbound| {
        inbound["tag"] == "bymevpn-attestation" || inbound["port"].as_u64() == Some(u64::from(port))
    }) {
        return Err("Локальный тест VPN уже добавлен.".into());
    }
    inbounds.push(json!({
        "tag": "bymevpn-attestation",
        "listen": "127.0.0.1",
        "port": port,
        "protocol": "http",
        "settings": {
            "users": [{"user": user, "pass": password}],
            "allowTransparent": false
        }
    }));
    // Exact tag match, ahead of RU bypass, DNS and any user routing rule:
    // this test cannot accidentally escape via a 'direct' outbound.
    config["routing"]["rules"].as_array_mut().unwrap().insert(
        0,
        json!({
            "type": "field",
            "inboundTag": ["bymevpn-attestation"],
            "outboundTag": "proxy"
        }),
    );
    Ok(())
}

/// Pre-connection server test: reuse the *actual* selected outbound and the
/// authenticated loopback HTTP listener, but DO NOT install a TUN, DNS rules,
/// WFP filters or any system routes. This must run before full VPN startup.
pub fn preflight_attestation_config(config: &Value) -> Result<Value, String> {
    let probe = config["inbounds"]
        .as_array()
        .and_then(|inbounds| {
            inbounds.iter().find(|inbound| {
                inbound["tag"] == "bymevpn-attestation"
                    && inbound["protocol"] == "http"
                    && inbound["listen"] == "127.0.0.1"
                    && inbound["settings"]["users"]
                        .as_array()
                        .is_some_and(|users| !users.is_empty())
            })
        })
        .ok_or("Отсутствует безопасный локальный тест VPN.")?;
    let outbounds = config["outbounds"]
        .as_array()
        .filter(|outbounds| outbounds.iter().any(|outbound| outbound["tag"] == "proxy"))
        .ok_or("Отсутствует исходящий VPN-протокол.")?;

    // Avoid copying rules that belong to TUN interception. A single rule
    // routes this local test straight through the selected proxy outbound.
    let mut preflight = json!({
        "log": {"loglevel": "warning"},
        "inbounds": [probe],
        "outbounds": outbounds,
        "routing": {
            "domainStrategy": "AsIs",
            "rules": [{
                "type": "field",
                "inboundTag": ["bymevpn-attestation"],
                "outboundTag": "proxy"
            }]
        }
    });
    if let Some(dns) = config.get("dns") {
        preflight["dns"] = dns.clone();
    }
    Ok(preflight)
}

pub fn supports_windows_session(session: &Value) -> bool {
    build_tun_config_ext(session, false, "none", "cloudflare").is_ok()
}

/// Friendly name of the TUN adapter. The service verifies that the interface it
/// finds in Windows carries exactly this name, so a config that renames the
/// adapter is refused before the core is started.
pub const ADAPTER_NAME: &str = "ByMeVPN";
/// IPv4 and IPv6 gateways the TUN inbound owns. Fixed, not client supplied.
pub const TUN_GATEWAYS: [&str; 2] = ["172.31.255.1/30", "fd30:31:255::1/64"];
/// MTU bounds accepted for the tunnel adapter.
pub const MTU_MIN: u64 = 1280;
pub const MTU_MAX: u64 = 1500;

/// Fixed invariants every generated document must satisfy.
///
/// The builder already produces these values, so a violation can only mean the
/// document was assembled by something other than this crate. Checking them
/// anyway is what makes the guarantee independent of the caller.
pub fn enforce_invariants(config: &Value) -> Result<(), String> {
    let broken = || "Не удалось безопасно подготовить VPN-соединение.".to_string();
    let object = config.as_object().ok_or_else(broken)?;
    for key in object.keys() {
        if !matches!(
            key.as_str(),
            "log" | "dns" | "inbounds" | "outbounds" | "routing"
        ) {
            return Err(broken());
        }
    }
    if config["log"].as_object().is_none() || config["log"]["access"].is_string() {
        return Err(broken());
    }
    if !matches!(
        config["log"]["loglevel"].as_str(),
        Some("warning" | "error" | "none")
    ) {
        return Err(broken());
    }

    let inbounds = config["inbounds"].as_array().ok_or_else(broken)?;
    let tun_inbounds: Vec<&Value> = inbounds
        .iter()
        .filter(|inbound| inbound["protocol"] == "tun")
        .collect();
    if tun_inbounds.len() != 1 {
        return Err(broken());
    }
    for inbound in inbounds {
        if inbound["protocol"] != "tun" && inbound["listen"] != "127.0.0.1" {
            return Err(broken());
        }
    }
    let tun = tun_inbounds[0];
    let settings = &tun["settings"];
    if settings["name"] != ADAPTER_NAME {
        return Err(broken());
    }
    match settings["mtu"].as_u64() {
        Some(mtu) if (MTU_MIN..=MTU_MAX).contains(&mtu) => {}
        _ => return Err(broken()),
    }
    let gateway = settings["gateway"].as_array().ok_or_else(broken)?;
    if gateway.len() != TUN_GATEWAYS.len()
        || !TUN_GATEWAYS
            .iter()
            .all(|expected| gateway.iter().any(|value| value == expected))
    {
        return Err(broken());
    }
    let table = settings["autoSystemRoutingTable"]
        .as_array()
        .ok_or_else(broken)?;
    for required in ["0.0.0.0/0", "::/0"] {
        if !table.iter().any(|value| value == required) {
            return Err(broken());
        }
    }
    let leak_protection = settings["autoSystemWfpBlockLeak"]
        .as_array()
        .ok_or_else(broken)?;
    // These are mandatory safety controls, not optional performance flags:
    // DNS must not escape the TUN and traffic rejected by a misconfigured TUN
    // must not fall through to a physical adapter.
    for required in ["dns", "misconfigtun"] {
        if !leak_protection.iter().any(|entry| entry == required) {
            return Err(broken());
        }
    }

    let outbounds = config["outbounds"].as_array().ok_or_else(broken)?;
    for tag in ["proxy", "direct", "block", "dns-out"] {
        if !outbounds.iter().any(|outbound| outbound["tag"] == tag) {
            return Err(broken());
        }
    }
    if config["routing"]["rules"].as_array().is_none() {
        return Err(broken());
    }
    Ok(())
}

/// Invariants of the tunnel document before the local test listener is added.
pub fn enforce_tun_invariants(config: &Value) -> Result<(), String> {
    enforce_invariants(config)
}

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
