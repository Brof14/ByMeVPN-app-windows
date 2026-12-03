//! The kernel filter plan.
//!
//! This module decides *what* the kill switch installs. It is pure: it turns a
//! [`Policy`] into an ordered list of [`Rule`]s with stable derived keys, and
//! it never talks to Windows. `wfp` translates the rules into
//! `FWPM_FILTER0` entries; the split keeps the decision reviewable and unit
//! tested on any host.
//!
//! Leak coverage is structural rather than a list of blocked ports:
//!
//! * every rule family (IPv4 and IPv6) gets a default block, so a stack
//!   without a tunnel cannot fall back to the physical adapter;
//! * traffic through the tunnel interface is not blocked at all, so the
//!   tunnel keeps working without an allow rule per protocol;
//! * the VPN endpoint, loopback and DHCP are permitted above the block;
//! * DNS to any resolver outside the tunnel is blocked explicitly, so a
//!   resolver configured on the physical adapter cannot answer.

use sha2::{Digest, Sha256};
use std::net::IpAddr;

/// Name of the WFP provider this project owns. Used to find and remove only
/// our own filters.
pub const PROVIDER_NAME: &str = "ByMeVPN kill switch";
/// Name of the WFP sublayer that holds our filters.
pub const SUBLAYER_NAME: &str = "ByMeVPN kill switch policy";

/// Address family a rule applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Family {
    V4,
    V6,
}

impl Family {
    pub fn as_str(self) -> &'static str {
        match self {
            Family::V4 => "v4",
            Family::V6 => "v6",
        }
    }
}

/// What a rule does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuleKind {
    /// Permit traffic whose local interface is the tunnel.
    PermitTunnel,
    /// Permit traffic to one VPN endpoint address.
    PermitEndpoint,
    /// Permit loopback so local applications keep working.
    PermitLoopback,
    /// Permit DHCP so the machine keeps a lease while blocked.
    PermitDhcp,
    /// Block DNS to a resolver outside the tunnel.
    BlockDnsBypass,
    /// Block everything else.
    BlockAll,
}

impl RuleKind {
    pub fn permits(self) -> bool {
        matches!(
            self,
            RuleKind::PermitTunnel
                | RuleKind::PermitEndpoint
                | RuleKind::PermitLoopback
                | RuleKind::PermitDhcp
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            RuleKind::PermitTunnel => "permit-tunnel",
            RuleKind::PermitEndpoint => "permit-endpoint",
            RuleKind::PermitLoopback => "permit-loopback",
            RuleKind::PermitDhcp => "permit-dhcp",
            RuleKind::BlockDnsBypass => "block-dns-bypass",
            RuleKind::BlockAll => "block-all",
        }
    }
}

/// Weights make the intent explicit instead of relying on WFP's automatic
/// ordering. Higher wins inside our sublayer.
pub const WEIGHT_PERMIT_TUNNEL: u64 = 0x7FFF_0000_0000_0000;
pub const WEIGHT_PERMIT_ENDPOINT: u64 = 0x7FFE_0000_0000_0000;
pub const WEIGHT_PERMIT_LOOPBACK: u64 = 0x7FFD_0000_0000_0000;
pub const WEIGHT_PERMIT_DHCP: u64 = 0x7FFC_0000_0000_0000;
pub const WEIGHT_BLOCK_DNS: u64 = 0x1000_0000_0000_0000;
pub const WEIGHT_BLOCK_ALL: u64 = 0x0FFF_0000_0000_0000;

/// One installed rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// Stable identity from which the WFP filter key is derived.
    pub id: String,
    pub kind: RuleKind,
    pub family: Family,
    pub weight: u64,
    /// Remote address for endpoint and loopback rules.
    pub address: Option<IpAddr>,
}

impl Rule {
    /// Deterministic 128 bit key for this rule, derived from the provider
    /// namespace and the rule identity. The version/variant bits are set so
    /// the value is a well-formed GUID and the same rule always maps to the
    /// same filter, which makes re-arming idempotent.
    pub fn key(&self) -> [u8; 16] {
        let mut hasher = Sha256::new();
        hasher.update(b"bymevpn-kill-switch-filter-v1");
        hasher.update(self.id.as_bytes());
        let digest = hasher.finalize();
        let mut key = [0u8; 16];
        key.copy_from_slice(&digest[..16]);
        key[6] = (key[6] & 0x0F) | 0x50;
        key[8] = (key[8] & 0x3F) | 0x80;
        key
    }

    /// `{xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx}` form for logs and tests.
    pub fn key_text(&self) -> String {
        format_guid(&self.key())
    }
}

/// Formats 16 bytes as a GUID string.
pub fn format_guid(bytes: &[u8; 16]) -> String {
    let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{{{}-{}-{}-{}-{}}}",
        hex[0..4].concat(),
        hex[4..6].concat(),
        hex[6..8].concat(),
        hex[8..10].concat(),
        hex[10..16].concat()
    )
}

/// Inputs to the plan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    /// LUID of the ByMeVPN adapter when the tunnel exists. `None` means the
    /// tunnel is down, and the plan then blocks everything except the
    /// endpoint, loopback and DHCP.
    pub tunnel_luid: Option<u64>,
    /// Addresses of the VPN endpoint that must stay reachable.
    pub endpoints: Vec<IpAddr>,
    /// Allow DHCP so a blocked machine keeps its lease.
    pub allow_dhcp: bool,
    /// Block plaintext DNS on the physical path.
    pub block_dns_bypass: bool,
}

/// Builds the ordered plan. Order is deterministic so enumeration and logs
/// can be compared directly.
pub fn build(policy: &Policy) -> Vec<Rule> {
    let mut rules = Vec::new();
    for family in [Family::V4, Family::V6] {
        if let Some(luid) = policy.tunnel_luid {
            rules.push(Rule {
                id: format!("permit-tunnel-{}-{luid}", family.as_str()),
                kind: RuleKind::PermitTunnel,
                family,
                weight: WEIGHT_PERMIT_TUNNEL,
                address: None,
            });
        }
        for address in policy
            .endpoints
            .iter()
            .filter(|address| matches_family(**address, family))
        {
            rules.push(Rule {
                id: format!("permit-endpoint-{}-{address}", family.as_str()),
                kind: RuleKind::PermitEndpoint,
                family,
                weight: WEIGHT_PERMIT_ENDPOINT,
                address: Some(*address),
            });
        }
        rules.push(Rule {
            id: format!("permit-loopback-{}", family.as_str()),
            kind: RuleKind::PermitLoopback,
            family,
            weight: WEIGHT_PERMIT_LOOPBACK,
            address: Some(loopback_address(family)),
        });
        if policy.allow_dhcp {
            rules.push(Rule {
                id: format!("permit-dhcp-{}", family.as_str()),
                kind: RuleKind::PermitDhcp,
                family,
                weight: WEIGHT_PERMIT_DHCP,
                address: None,
            });
        }
        // Without a tunnel there is no "outside" to distinguish: the DNS rule
        // needs the tunnel interface to stay precise, and the default block
        // already covers DNS in that case.
        if policy.block_dns_bypass && policy.tunnel_luid.is_some() {
            rules.push(Rule {
                id: format!("block-dns-bypass-{}", family.as_str()),
                kind: RuleKind::BlockDnsBypass,
                family,
                weight: WEIGHT_BLOCK_DNS,
                address: None,
            });
        }
        rules.push(Rule {
            id: format!("block-all-{}", family.as_str()),
            kind: RuleKind::BlockAll,
            family,
            weight: WEIGHT_BLOCK_ALL,
            address: None,
        });
    }
    rules
}

/// True when `address` belongs to `family`.
pub fn matches_family(address: IpAddr, family: Family) -> bool {
    matches!(
        (address, family),
        (IpAddr::V4(_), Family::V4) | (IpAddr::V6(_), Family::V6)
    )
}

fn loopback_address(family: Family) -> IpAddr {
    match family {
        Family::V4 => IpAddr::V4(std::net::Ipv4Addr::new(127, 0, 0, 1)),
        Family::V6 => IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn policy() -> Policy {
        Policy {
            tunnel_luid: Some(0x0002_0000_0000_0001),
            endpoints: vec![
                IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)),
                IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 7)),
            ],
            allow_dhcp: true,
            block_dns_bypass: true,
        }
    }

    #[test]
    fn both_families_get_a_default_block_even_without_a_tunnel() {
        let empty = build(&Policy::default());
        for family in [Family::V4, Family::V6] {
            assert!(
                empty
                    .iter()
                    .any(|rule| rule.family == family && rule.kind == RuleKind::BlockAll),
                "{} must be blocked",
                family.as_str()
            );
        }
        assert!(!empty.iter().any(|rule| rule.kind == RuleKind::PermitTunnel));
    }

    #[test]
    fn dns_bypass_is_blocked_on_both_families() {
        let rules = build(&policy());
        for family in [Family::V4, Family::V6] {
            assert!(rules
                .iter()
                .any(|rule| rule.family == family && rule.kind == RuleKind::BlockDnsBypass));
        }
    }

    #[test]
    fn endpoint_allows_are_split_by_family() {
        let rules = build(&policy());
        let v4: Vec<_> = rules
            .iter()
            .filter(|rule| rule.kind == RuleKind::PermitEndpoint && rule.family == Family::V4)
            .collect();
        let v6: Vec<_> = rules
            .iter()
            .filter(|rule| rule.kind == RuleKind::PermitEndpoint && rule.family == Family::V6)
            .collect();
        assert_eq!(v4.len(), 1);
        assert_eq!(v6.len(), 1);
        assert_eq!(v4[0].address, Some("203.0.113.7".parse().unwrap()));
        assert_eq!(v6[0].address, Some("2001:db8::7".parse().unwrap()));
    }

    #[test]
    fn tunnel_and_endpoint_permits_outrank_blocks() {
        let rules = build(&policy());
        for rule in rules.iter().filter(|rule| rule.kind.permits()) {
            assert!(rule.weight > WEIGHT_BLOCK_DNS);
            assert!(rule.weight > WEIGHT_BLOCK_ALL);
        }
        assert!(WEIGHT_BLOCK_DNS > WEIGHT_BLOCK_ALL);
    }

    #[test]
    fn rule_keys_are_deterministic_unique_and_stable() {
        let first = build(&policy());
        let second = build(&policy());
        assert_eq!(first, second);
        let keys: Vec<_> = first.iter().map(Rule::key).collect();
        let mut unique = keys.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), keys.len());

        let mut changed = policy();
        changed.endpoints.push("198.51.100.9".parse().unwrap());
        let keys_after: Vec<_> = build(&changed).iter().map(Rule::key).collect();
        assert_ne!(keys, keys_after);
    }

    #[test]
    fn keys_are_well_formed_guids() {
        for rule in build(&policy()) {
            let text = rule.key_text();
            assert_eq!(text.len(), 38);
            assert!(text.starts_with('{') && text.ends_with('}'));
            assert_eq!(rule.key()[6] >> 4, 5);
            assert_eq!(rule.key()[8] >> 6, 2);
        }
    }

    #[test]
    fn each_family_lists_permits_before_blocks() {
        let rules = build(&policy());
        for family in [Family::V4, Family::V6] {
            let weights: Vec<u64> = rules
                .iter()
                .filter(|rule| rule.family == family)
                .map(|rule| rule.weight)
                .collect();
            let mut sorted = weights.clone();
            sorted.sort_by(|a, b| b.cmp(a));
            assert_eq!(weights, sorted, "{} must be ordered", family.as_str());
        }
    }

    #[test]
    fn every_permit_is_scoped_to_the_tunnel_a_protocol_or_an_address() {
        // Structural check: no permit opens the physical path wholesale. Each
        // one is either the tunnel interface, DHCP, loopback or one endpoint
        // address, so a host behind the physical adapter stays blocked.
        for rule in build(&policy()) {
            if rule.kind.permits() {
                assert!(
                    matches!(rule.kind, RuleKind::PermitTunnel | RuleKind::PermitDhcp)
                        || rule.address.is_some(),
                    "a permit must name the tunnel, DHCP or one address"
                );
            }
        }
    }
}
