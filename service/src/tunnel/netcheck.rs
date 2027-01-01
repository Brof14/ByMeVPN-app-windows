//! Evidence that Windows is really sending traffic through the tunnel.
//!
//! The desktop client used to read routes with PowerShell and then trust the
//! text. The service reads the same facts from the IP Helper API, which is the
//! source Windows itself uses, and answers three questions the UI needs:
//!
//! * does the ByMeVPN adapter exist, is it up, what address and MTU does it
//!   carry, and does it have DNS servers?
//! * which interface would Windows **actually** use to reach a public
//!   address, for IPv4 and for IPv6?
//! * is IPv6 enabled on a physical adapter while the tunnel has no IPv6
//!   default route, i.e. would IPv6 leave outside the VPN?
//!
//! Everything is read-only except [`cleanup_adapter`], which removes only
//! routes and DNS settings that belong to the ByMeVPN adapter.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use windows_sys::Win32::NetworkManagement::IpHelper as ip;
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR_INET};

use crate::netcfg::{self, ADAPTER_ALIAS};

/// Public IPv4 address the routing engine is asked about. It answers "which
/// interface carries ordinary internet", independent of the cable or Wi-Fi in
/// use, and no packet is sent.
const PUBLIC_V4: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
/// The same question for IPv6.
const PUBLIC_V6: Ipv6Addr = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);

const ERROR_SUCCESS: u32 = 0;
const IF_OPER_STATUS_UP: i32 = 1;
/// `IF_TYPE_SOFTWARE_LOOPBACK`, which never carries user traffic.
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;

/// What the adapter currently looks like.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdapterState {
    pub present: bool,
    pub up: bool,
    pub luid: Option<u64>,
    pub mtu: u32,
    pub ipv4: u8,
    pub ipv6: u8,
    pub dns_servers: u32,
    /// First IPv4 address in CIDR form, for the diagnostic screen.
    pub address: String,
}

impl AdapterState {
    /// The adapter is ready to carry the default route.
    pub fn usable(&self) -> bool {
        self.present && self.up && self.luid.is_some() && self.ipv4 >= 1
    }

    /// DNS is either inside the tunnel or deliberately absent.
    pub fn dns_ready(&self) -> bool {
        self.dns_servers >= 1
    }
}

/// Reads the ByMeVPN adapter through the IP Helper API.
pub fn adapter_state() -> AdapterState {
    let mut state = AdapterState::default();
    let Some(buffer) = adapter_table() else {
        return state;
    };
    let mut current = buffer.as_ptr() as *const ip::IP_ADAPTER_ADDRESSES_LH;
    while !current.is_null() {
        let adapter = unsafe { &*current };
        let name = unsafe { wide_to_string(adapter.FriendlyName) };
        if name.eq_ignore_ascii_case(ADAPTER_ALIAS) {
            state.present = true;
            state.up = adapter.OperStatus == IF_OPER_STATUS_UP;
            state.mtu = adapter.Mtu;
            state.luid = luid_value(adapter.Luid);
            state.dns_servers = unsafe { count_dns_servers(adapter.FirstDnsServerAddress) };
            unsafe { count_unicast(adapter.FirstUnicastAddress, &mut state) };
            return state;
        }
        current = adapter.Next;
    }
    state
}

/// Tri-state presence check. None means Windows failed to enumerate its
/// interfaces; it must never be treated as proof that the adapter is gone.
pub fn adapter_presence() -> Option<bool> {
    let buffer = adapter_table()?;
    let mut current = buffer.as_ptr() as *const ip::IP_ADAPTER_ADDRESSES_LH;
    while !current.is_null() {
        let adapter = unsafe { &*current };
        let name = unsafe { wide_to_string(adapter.FriendlyName) };
        if name.eq_ignore_ascii_case(ADAPTER_ALIAS) {
            return Some(true);
        }
        current = adapter.Next;
    }
    Some(false)
}

fn confirmed_adapter_absence(presence: Option<bool>) -> bool {
    matches!(presence, Some(false))
}

/// True only when a successful Windows interface-table read confirms absence.
/// An enumeration error is not equivalent to a missing interface.
pub fn adapter_gone() -> bool {
    confirmed_adapter_absence(adapter_presence())
}

/// True when an adapter other than the tunnel has IPv6 configured and the
/// tunnel does not own the IPv6 default route.
///
/// Link-local addresses are included on purpose: the check then answers "is
/// IPv6 a live path on this machine" and can never under-report a leak.
pub fn ipv6_leak(adapter: &AdapterState) -> bool {
    let Some(tunnel) = adapter.luid else {
        return physical_ipv6_present(None);
    };
    // Windows' own selection, not merely "a route exists". A route whose
    // metric loses to the physical adapter protects nothing.
    if best_route_luid(IpAddr::V6(PUBLIC_V6)) == Some(tunnel) {
        return false;
    }
    physical_ipv6_present(Some(tunnel))
}

/// The interface Windows would use to send a packet to `destination`.
///
/// The forwarding table alone is not an answer: a route's metric is only half
/// the decision. Windows adds the interface metric to it, and two default
/// routes with metric 0 are common (the tunnel's and the physical one), so
/// comparing raw route metrics picks whichever row the table returns first.
/// [`ip::GetBestRoute2`] is the lookup Windows itself performs, so the answer
/// is the interface that really carries traffic.
pub fn best_route_luid(destination: IpAddr) -> Option<u64> {
    let destination = sockaddr(destination);
    let mut best_route: ip::MIB_IPFORWARD_ROW2 = unsafe { std::mem::zeroed() };
    let mut best_source: SOCKADDR_INET = unsafe { std::mem::zeroed() };
    let status = unsafe {
        ip::GetBestRoute2(
            std::ptr::null(),
            0,
            std::ptr::null(),
            &destination,
            0,
            &mut best_route,
            &mut best_source,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let luid = unsafe { best_route.InterfaceLuid.Value };
    (luid != 0).then_some(luid)
}

/// True when Windows sends public traffic through the tunnel for both
/// families.
pub fn tunnel_owns_defaults(adapter: &AdapterState) -> (bool, bool) {
    let Some(luid) = adapter.luid else {
        return (false, false);
    };
    (
        best_route_luid(IpAddr::V4(PUBLIC_V4)) == Some(luid),
        best_route_luid(IpAddr::V6(PUBLIC_V6)) == Some(luid),
    )
}

/// Builds the socket address `GetBestRoute2` expects.
fn sockaddr(address: IpAddr) -> SOCKADDR_INET {
    let mut value: SOCKADDR_INET = unsafe { std::mem::zeroed() };
    match address {
        IpAddr::V4(v4) => {
            value.Ipv4.sin_family = AF_INET as u16;
            value.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(v4.octets());
        }
        IpAddr::V6(v6) => {
            value.Ipv6.sin6_family = AF_INET6 as u16;
            value.Ipv6.sin6_addr.u.Byte = v6.octets();
        }
    }
    value
}

/// Result of restoring the adapter after the managed core has stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanupReport {
    pub routes_removed: u32,
    pub routes_ok: bool,
    pub dns_ok: bool,
}

impl CleanupReport {
    /// An absent adapter has no remaining routes or DNS binding. Otherwise
    /// both restoration operations must have succeeded before WFP is released.
    pub fn safe_to_release(&self, adapter_gone: bool) -> bool {
        adapter_gone || (self.routes_ok && self.dns_ok)
    }
}

/// Removes ByMeVPN routes and resets the adapter's DNS. Never touches another
/// interface. Errors are preserved: a zero route count is not the same as a
/// failed Windows route-table operation.
pub fn cleanup_adapter() -> CleanupReport {
    let routes = netcfg::remove_adapter_routes();
    let dns = netcfg::reset_adapter_dns();
    if let Err(error) = &dns {
        crate::audit::line(&format!("DNS cleanup failed: {error}"));
    }
    CleanupReport {
        routes_removed: routes.as_ref().copied().unwrap_or(0),
        routes_ok: routes.is_ok(),
        dns_ok: dns.is_ok(),
    }
}

#[cfg(test)]
mod cleanup_tests {
    use super::{confirmed_adapter_absence, CleanupReport};

    #[test]
    fn an_adapter_enumeration_error_is_not_treated_as_absence() {
        assert!(!confirmed_adapter_absence(None));
        assert!(!confirmed_adapter_absence(Some(true)));
        assert!(confirmed_adapter_absence(Some(false)));
    }

    #[test]
    fn protection_is_released_only_after_routes_and_dns_are_restored() {
        let complete = CleanupReport {
            routes_removed: 2,
            routes_ok: true,
            dns_ok: true,
        };
        assert!(complete.safe_to_release(false));

        let route_failure = CleanupReport {
            routes_removed: 0,
            routes_ok: false,
            dns_ok: true,
        };
        assert!(!route_failure.safe_to_release(false));

        let dns_failure = CleanupReport {
            routes_removed: 2,
            routes_ok: true,
            dns_ok: false,
        };
        assert!(!dns_failure.safe_to_release(false));

        assert!(route_failure.safe_to_release(true));
        assert!(dns_failure.safe_to_release(true));
    }
}

/// True when any non-tunnel, non-loopback adapter has an IPv6 unicast address.
fn physical_ipv6_present(exclude: Option<u64>) -> bool {
    let Some(buffer) = adapter_table() else {
        return false;
    };
    let mut current = buffer.as_ptr() as *const ip::IP_ADAPTER_ADDRESSES_LH;
    while !current.is_null() {
        let adapter = unsafe { &*current };
        let luid = luid_value(adapter.Luid);
        let skip =
            luid.is_none() || luid == exclude || adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK || {
                let name = unsafe { wide_to_string(adapter.FriendlyName) };
                name.eq_ignore_ascii_case(ADAPTER_ALIAS)
            };
        if !skip {
            let mut probe = AdapterState::default();
            unsafe { count_unicast(adapter.FirstUnicastAddress, &mut probe) };
            if probe.ipv6 > 0 {
                return true;
            }
        }
        current = adapter.Next;
    }
    false
}

fn adapter_table() -> Option<Vec<u8>> {
    let mut buffer: Vec<u8> = vec![0; 24 * 1024];
    let mut size = buffer.len() as u32;
    let flags =
        ip::GAA_FLAG_INCLUDE_PREFIX | ip::GAA_FLAG_SKIP_ANYCAST | ip::GAA_FLAG_SKIP_MULTICAST;
    for _ in 0..4 {
        let status = unsafe {
            ip::GetAdaptersAddresses(
                AF_UNSPEC as u32,
                flags,
                std::ptr::null_mut(),
                buffer.as_mut_ptr() as *mut ip::IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
        if status == 0 {
            return Some(buffer);
        }
        if status == 111 {
            buffer.resize(size as usize, 0);
            continue;
        }
        return None;
    }
    None
}

unsafe fn count_dns_servers(mut entry: *mut ip::IP_ADAPTER_DNS_SERVER_ADDRESS_XP) -> u32 {
    let mut count = 0;
    while !entry.is_null() {
        count += 1;
        entry = (*entry).Next;
    }
    count
}

unsafe fn count_unicast(
    mut entry: *mut ip::IP_ADAPTER_UNICAST_ADDRESS_LH,
    state: &mut AdapterState,
) {
    while !entry.is_null() {
        let address = (*entry).Address;
        if !address.lpSockaddr.is_null() {
            let family = (*address.lpSockaddr).sa_family;
            if family == AF_INET as u16 {
                state.ipv4 = state.ipv4.saturating_add(1);
            } else if family == AF_INET6 as u16 {
                state.ipv6 = state.ipv6.saturating_add(1);
            }
        }
        entry = (*entry).Next;
    }
}

fn luid_value(luid: NET_LUID_LH) -> Option<u64> {
    let value = unsafe { luid.Value };
    (value != 0).then_some(value)
}

unsafe fn wide_to_string(pointer: *const u16) -> String {
    if pointer.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *pointer.add(len) != 0 && len < 512 {
        len += 1;
    }
    String::from_utf16_lossy(std::slice::from_raw_parts(pointer, len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absent_adapter_is_never_usable() {
        let state = AdapterState::default();
        assert!(!state.usable());
        assert!(!state.dns_ready());
    }

    #[test]
    fn public_destinations_carry_the_right_address_family() {
        let v4 = sockaddr(IpAddr::V4(PUBLIC_V4));
        let v6 = sockaddr(IpAddr::V6(PUBLIC_V6));
        unsafe {
            assert_eq!(v4.Ipv4.sin_family, AF_INET as u16);
            assert_eq!(
                v4.Ipv4.sin_addr.S_un.S_addr,
                u32::from_ne_bytes([1, 1, 1, 1])
            );
            assert_eq!(v6.Ipv6.sin6_family, AF_INET6 as u16);
            assert_eq!(v6.Ipv6.sin6_addr.u.Byte[0], 0x26);
        }
    }

    #[test]
    fn a_ready_adapter_needs_an_address_and_dns() {
        let state = AdapterState {
            present: true,
            up: true,
            luid: Some(7),
            mtu: 1500,
            ipv4: 1,
            ipv6: 1,
            dns_servers: 2,
            address: "172.31.255.1/30".to_string(),
        };
        assert!(state.usable());
        assert!(state.dns_ready());
    }
}
