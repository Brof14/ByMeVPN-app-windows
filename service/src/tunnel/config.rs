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
mod tests;
