//! Wire format between the desktop client and the privileged service.
//!
//! The client can only reach a fixed set of typed commands. There is no
//! command that accepts a path, an executable, a command line, a script or a
//! free-form destination, so a compromised client cannot turn the pipe into
//! "run this as administrator". Every frame is a JSON object with a tagged
//! `type`; unknown fields are rejected so a future client cannot smuggle
//! something the running service does not understand.
//!
//! Framing is a 4 byte little-endian length followed by that many UTF-8 bytes.
//! The length is checked before allocation and capped at [`MAX_FRAME_BYTES`].

use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::IpAddr;

use crate::endpoint;

/// Bumped whenever the meaning of a command changes. The service refuses any
/// other version instead of guessing.
pub const PROTOCOL_VERSION: u32 = 1;
/// Largest accepted frame. Status replies are the biggest thing either side
/// sends and stay well below this.
pub const MAX_FRAME_BYTES: usize = 16 * 1024;
/// A single connection may issue this many commands before the service closes
/// it, so a client cannot hold a worker forever by streaming requests.
pub const MAX_REQUESTS_PER_CONNECTION: u64 = 512;
/// Socket-free endpoint hosts are short; anything longer is not a hostname.
pub const MAX_HOST_CHARS: usize = 253;
/// Secrets are hex encoded; 32 bytes of entropy is 64 characters.
pub const SESSION_CHARS: usize = 32;

/// One protocol frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "type")]
pub enum Frame {
    /// First client frame: offers a fresh random nonce.
    ClientHello { protocol: u32, nonce: String },
    /// Service answer: issues a one-shot session bound to that nonce.
    ServerHello {
        protocol: u32,
        nonce: String,
        session: String,
    },
    /// A command. `seq` must strictly increase within a session.
    Request {
        protocol: u32,
        session: String,
        seq: u64,
        command: Command,
    },
    /// The answer. `seq` echoes the request so a delayed reply cannot be
    /// mistaken for the answer to a later command.
    Response {
        protocol: u32,
        seq: u64,
        ok: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<StatusReport>,
    },
}

/// Everything the client is allowed to ask for.
///
/// Deliberately closed: no `Run`, no `Exec`, no `Path`, no `Args`. Adding an
/// operation is a code change on both sides, reviewed like any other
/// privileged surface.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "command")]
pub enum Command {
    /// Liveness and version check. Never touches the network stack.
    Ping,
    /// Read the real state of the service. Never touches the network stack.
    Status,
    /// Arm or disarm the kernel kill switch.
    KillSwitchSet { enabled: bool },
    /// Re-apply the plan and re-verify it; used after a tunnel change.
    KillSwitchReconcile,
    /// Declare the VPN endpoint the switch must keep reachable. The service
    /// resolves the name itself; the client never supplies addresses.
    EndpointSet { host: String, port: u16 },
    /// Forget the endpoint allowlist.
    EndpointClear,
    /// Remove ByMeVPN-owned routes and reset DNS on the ByMeVPN adapter.
    NetworkRecover,
}

/// A validated, normalised endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
}

impl Command {
    /// Validates every argument before the command reaches privileged code.
    ///
    /// Returns the endpoint for `EndpointSet` so the caller never re-parses
    /// the raw string.
    pub fn validate(&self) -> Result<Option<Endpoint>, ProtocolError> {
        match self {
            Command::EndpointSet { host, port } => Ok(Some(Endpoint::parse(host, *port)?)),
            _ => Ok(None),
        }
    }

    /// Short stable name for the audit log. Never includes user input.
    pub fn name(&self) -> &'static str {
        match self {
            Command::Ping => "ping",
            Command::Status => "status",
            Command::KillSwitchSet { .. } => "kill-switch-set",
            Command::KillSwitchReconcile => "kill-switch-reconcile",
            Command::EndpointSet { .. } => "endpoint-set",
            Command::EndpointClear => "endpoint-clear",
            Command::NetworkRecover => "network-recover",
        }
    }
}

impl Endpoint {
    /// Accepts only an IP literal or a plain ASCII DNS name, plus a real port.
    ///
    /// Rejects anything that could be read as a path, a command line, a URL
    /// or an option: no separators, no shell metacharacters, no quotes, no
    /// whitespace, no `..`, no leading hyphen and no scheme.
    pub fn parse(host: &str, port: u16) -> Result<Self, ProtocolError> {
        let host = host.trim();
        if port == 0 {
            return Err(ProtocolError::BadEndpoint("порт"));
        }
        if host.is_empty() || host.len() > MAX_HOST_CHARS {
            return Err(ProtocolError::BadEndpoint("адрес"));
        }
        if host.parse::<IpAddr>().is_ok() {
            return Ok(Endpoint {
                host: host.to_ascii_lowercase(),
                port,
            });
        }
        if !host.is_ascii() {
            return Err(ProtocolError::BadEndpoint("адрес"));
        }
        if host.starts_with('-') || host.starts_with('.') || host.ends_with('.') {
            return Err(ProtocolError::BadEndpoint("адрес"));
        }
        if host.contains("..")
            || host.contains(
                &[
                    '/', '\\', ':', ';', '&', '|', '$', '`', '\'', '"', '%', '@', '?', '#', '=',
                    ' ', '\t',
                ][..],
            )
        {
            return Err(ProtocolError::BadEndpoint("адрес"));
        }
        let mut labels = 0usize;
        for label in host.split('.') {
            labels += 1;
            if label.is_empty() || label.len() > 63 {
                return Err(ProtocolError::BadEndpoint("адрес"));
            }
            if label.starts_with('-') || label.ends_with('-') {
                return Err(ProtocolError::BadEndpoint("адрес"));
            }
            if !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return Err(ProtocolError::BadEndpoint("адрес"));
            }
        }
        if labels < 2 {
            // A single label would be resolved through a search suffix the
            // service does not control.
            return Err(ProtocolError::BadEndpoint("адрес"));
        }
        Ok(Endpoint {
            host: host.to_ascii_lowercase(),
            port,
        })
    }

    /// Resolves the endpoint, bounded in count and time by the caller.
    pub fn resolve(&self) -> Vec<IpAddr> {
        endpoint::resolve(&self.host, self.port)
    }
}

/// Validates a hex nonce of the expected byte length.
pub fn valid_nonce(nonce: &str) -> bool {
    nonce.len() == 64 && nonce.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validates a hex session identifier.
pub fn valid_session(session: &str) -> bool {
    session.len() == SESSION_CHARS && session.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Monotonic command counter. Any repeat or reordering is refused, which is
/// what stops a replayed frame from re-arming or disarming the switch.
#[derive(Debug, Default)]
pub struct ReplayGuard {
    last_seq: u64,
}

impl ReplayGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Accepts a strictly increasing sequence number.
    pub fn accept(&mut self, seq: u64) -> Result<(), ProtocolError> {
        if seq == 0 {
            return Err(ProtocolError::Replay);
        }
        if seq <= self.last_seq {
            return Err(ProtocolError::Replay);
        }
        self.last_seq = seq;
        Ok(())
    }
}

/// State of the kernel filter set as the service last verified it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StatusReport {
    pub service_version: String,
    pub protocol: u32,
    pub kill_switch: KillSwitchView,
    pub tunnel: TunnelView,
    pub filters: FilterView,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KillSwitchView {
    /// One of `disabled`, `arming`, `active`, `recovering`, `failed`,
    /// `recovery_required`. Only `active` means verified protection.
    pub state: String,
    /// True when the user asked for protection.
    pub requested: bool,
    /// True when the switch is currently expected to block traffic. A state
    /// that blocks is not the same as a verified state.
    pub blocking: bool,
    /// Short Russian explanation shown to the user.
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TunnelView {
    pub adapter_present: bool,
    pub luid_known: bool,
    pub endpoint_configured: bool,
    pub endpoint_addresses: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FilterView {
    pub installed: u32,
    pub expected: u32,
    /// True only when enumeration matched the plan exactly.
    pub verified: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    TooLarge { len: usize },
    Empty,
    BadJson,
    UnsupportedVersion(u32),
    BadEndpoint(&'static str),
    Replay,
    BadSession,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProtocolError::TooLarge { len } => write!(f, "frame too large: {len}"),
            ProtocolError::Empty => write!(f, "empty frame"),
            ProtocolError::BadJson => write!(f, "malformed frame"),
            ProtocolError::UnsupportedVersion(v) => write!(f, "unsupported protocol {v}"),
            ProtocolError::BadEndpoint(what) => write!(f, "invalid {what}"),
            ProtocolError::Replay => write!(f, "replayed or out of order command"),
            ProtocolError::BadSession => write!(f, "bad session"),
        }
    }
}

impl std::error::Error for ProtocolError {}

/// Encodes one frame: 4 byte length prefix plus JSON.
pub fn encode_frame(frame: &Frame) -> Result<Vec<u8>, ProtocolError> {
    let body = serde_json::to_vec(frame).map_err(|_| ProtocolError::BadJson)?;
    if body.is_empty() {
        return Err(ProtocolError::Empty);
    }
    if body.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::TooLarge { len: body.len() });
    }
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Checks a length prefix before anything is allocated for the body.
pub fn frame_body_len(prefix: [u8; 4]) -> Result<usize, ProtocolError> {
    let len = u32::from_le_bytes(prefix) as usize;
    if len == 0 {
        return Err(ProtocolError::Empty);
    }
    if len > MAX_FRAME_BYTES {
        return Err(ProtocolError::TooLarge { len });
    }
    Ok(len)
}

/// Decodes a body (without the prefix) into a frame.
pub fn decode_body(body: &[u8]) -> Result<Frame, ProtocolError> {
    if body.is_empty() {
        return Err(ProtocolError::Empty);
    }
    if body.len() > MAX_FRAME_BYTES {
        return Err(ProtocolError::TooLarge { len: body.len() });
    }
    let frame: Frame = serde_json::from_slice(body).map_err(|_| ProtocolError::BadJson)?;
    match &frame {
        Frame::ClientHello { protocol, .. }
        | Frame::ServerHello { protocol, .. }
        | Frame::Request { protocol, .. }
        | Frame::Response { protocol, .. }
            if *protocol != PROTOCOL_VERSION =>
        {
            return Err(ProtocolError::UnsupportedVersion(*protocol));
        }
        _ => {}
    }
    if let Frame::Request { session, .. } = &frame {
        if !valid_session(session) {
            return Err(ProtocolError::BadSession);
        }
    }
    Ok(frame)
}

/// Full round trip, used by tests and by the client transport.
pub fn decode_frame(bytes: &[u8]) -> Result<Frame, ProtocolError> {
    if bytes.len() < 4 {
        return Err(ProtocolError::BadJson);
    }
    let len = frame_body_len([bytes[0], bytes[1], bytes[2], bytes[3]])?;
    if bytes.len() != len + 4 {
        return Err(ProtocolError::BadJson);
    }
    decode_body(&bytes[4..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello() -> Frame {
        Frame::ClientHello {
            protocol: PROTOCOL_VERSION,
            nonce: "a".repeat(64),
        }
    }

    #[test]
    fn frames_round_trip_through_the_length_prefix() {
        let bytes = encode_frame(&hello()).expect("encode");
        assert_eq!(decode_frame(&bytes).expect("decode"), hello());
    }

    #[test]
    fn request_round_trip_keeps_the_typed_command() {
        let frame = Frame::Request {
            protocol: PROTOCOL_VERSION,
            session: "b".repeat(SESSION_CHARS),
            seq: 7,
            command: Command::KillSwitchSet { enabled: true },
        };
        let bytes = encode_frame(&frame).unwrap();
        assert_eq!(decode_frame(&bytes).unwrap(), frame);
    }

    #[test]
    fn oversize_frame_is_refused_before_allocation() {
        let prefix = (MAX_FRAME_BYTES as u32 + 1).to_le_bytes();
        assert!(matches!(
            frame_body_len(prefix),
            Err(ProtocolError::TooLarge { .. })
        ));
        let prefix = u32::MAX.to_le_bytes();
        assert!(matches!(
            frame_body_len(prefix),
            Err(ProtocolError::TooLarge { .. })
        ));
    }

    #[test]
    fn zero_length_frame_is_refused() {
        assert_eq!(
            frame_body_len(0u32.to_le_bytes()),
            Err(ProtocolError::Empty)
        );
    }

    #[test]
    fn wrong_protocol_version_is_refused() {
        let frame = Frame::ClientHello {
            protocol: PROTOCOL_VERSION + 1,
            nonce: "a".repeat(64),
        };
        let bytes = encode_frame(&frame).unwrap();
        assert_eq!(
            decode_frame(&bytes),
            Err(ProtocolError::UnsupportedVersion(PROTOCOL_VERSION + 1))
        );
    }

    #[test]
    fn unknown_fields_are_rejected() {
        let raw = br#"{"type":"Request","protocol":1,"session":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","seq":1,"command":{"command":"Ping"},"extra":"x"}"#;
        assert_eq!(decode_body(raw), Err(ProtocolError::BadJson));
    }

    #[test]
    fn unknown_commands_are_rejected() {
        let raw = br#"{"type":"Request","protocol":1,"session":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","seq":1,"command":{"command":"RunShell","line":"whoami"}}"#;
        assert_eq!(decode_body(raw), Err(ProtocolError::BadJson));
    }

    #[test]
    fn a_complete_frame_must_match_its_prefix() {
        let mut bytes = encode_frame(&hello()).unwrap();
        bytes.push(0);
        assert_eq!(decode_frame(&bytes), Err(ProtocolError::BadJson));
    }

    #[test]
    fn replay_guard_accepts_only_increasing_sequences() {
        let mut guard = ReplayGuard::new();
        assert!(guard.accept(1).is_ok());
        assert!(guard.accept(2).is_ok());
        assert_eq!(guard.accept(2), Err(ProtocolError::Replay));
        assert_eq!(guard.accept(1), Err(ProtocolError::Replay));
        assert_eq!(guard.accept(0), Err(ProtocolError::Replay));
        assert!(guard.accept(3).is_ok());
    }

    #[test]
    fn endpoint_accepts_dns_names_and_ip_literals() {
        assert_eq!(
            Command::EndpointSet {
                host: "Edge.Example.COM".into(),
                port: 443
            }
            .validate()
            .unwrap()
            .unwrap()
            .host,
            "edge.example.com"
        );
        for host in [
            "1.2.3.4",
            "2001:db8::1",
            "vpn-1.example.com",
            "xn--p1ai.example",
        ] {
            let command = Command::EndpointSet {
                host: host.into(),
                port: 443,
            };
            assert!(command.validate().is_ok(), "{host} must be accepted");
        }
    }

    #[test]
    fn endpoint_rejects_paths_commands_and_urls() {
        for host in [
            "",
            "C:\\Windows\\System32\\cmd.exe",
            "/bin/sh",
            "example.com;whoami",
            "example.com && calc",
            "$(whoami)",
            "`whoami`",
            "example.com/../x",
            "https://example.com",
            "user@example.com",
            "-config",
            "example",
            ".example.com",
            "example..com",
            "exa mple.com",
            "пример.рф",
            "a\tb",
        ] {
            let command = Command::EndpointSet {
                host: host.into(),
                port: 443,
            };
            assert!(command.validate().is_err(), "{host} must be rejected");
        }
        assert!(Command::EndpointSet {
            host: "example.com".into(),
            port: 0
        }
        .validate()
        .is_err());
    }

    #[test]
    fn nonce_and_session_shapes_are_enforced() {
        assert!(valid_nonce(&"a".repeat(64)));
        assert!(!valid_nonce(&"a".repeat(63)));
        assert!(!valid_nonce(&"z".repeat(64)));
        assert!(valid_session(&"c".repeat(SESSION_CHARS)));
        assert!(!valid_session("short"));
    }

    #[test]
    fn command_names_are_stable_for_the_audit_log() {
        assert_eq!(Command::Ping.name(), "ping");
        assert_eq!(
            Command::KillSwitchSet { enabled: true }.name(),
            "kill-switch-set"
        );
        assert_eq!(
            Command::EndpointSet {
                host: "example.com".into(),
                port: 1
            }
            .name(),
            "endpoint-set"
        );
    }
}
