//! Endpoint name resolution for the allowlist.
//!
//! The service resolves the name itself so the client never decides which
//! addresses the kill switch must keep reachable. The result is bounded in
//! count so a hostile DNS answer cannot flood the filter set.

use std::net::{IpAddr, ToSocketAddrs};

/// Upper bound on addresses kept for one endpoint.
pub const MAX_ENDPOINT_ADDRESSES: usize = 8;

/// Resolves `host:port` to at most [`MAX_ENDPOINT_ADDRESSES`] addresses.
///
/// Resolution failures are reported as an empty list; the caller then keeps
/// the switch fail-closed rather than inventing an exception.
pub fn resolve(host: &str, port: u16) -> Vec<IpAddr> {
    let mut addresses = Vec::new();
    let Ok(iter) = (host, port).to_socket_addrs() else {
        return addresses;
    };
    for socket in iter {
        let address = socket.ip();
        if address.is_unspecified() || address.is_multicast() {
            continue;
        }
        if addresses.contains(&address) {
            continue;
        }
        addresses.push(address);
        if addresses.len() >= MAX_ENDPOINT_ADDRESSES {
            break;
        }
    }
    addresses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_literals_resolve_without_dns() {
        assert_eq!(
            resolve("203.0.113.7", 443),
            vec!["203.0.113.7".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(
            resolve("2001:db8::7", 443),
            vec!["2001:db8::7".parse::<IpAddr>().unwrap()]
        );
    }

    #[test]
    fn unresolvable_names_yield_no_addresses() {
        assert!(resolve("does-not-exist.invalid", 443).is_empty());
    }

    #[test]
    fn results_are_bounded_and_deduplicated() {
        let addresses = resolve("localhost", 443);
        assert!(addresses.len() <= MAX_ENDPOINT_ADDRESSES);
        let mut seen = addresses.clone();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), addresses.len());
    }
}
