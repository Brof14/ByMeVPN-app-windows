//! Evidence that Windows is really sending traffic through the tunnel.
//!
//! The desktop client used to read routes with PowerShell and then trust the
//! text. The service reads the same facts from the IP Helper API, which is the
//! source Windows itself uses, and answers three questions the UI needs:
//!
//! * does the ByMeVPN adapter exist, is it up, what address and MTU does it
//!   carry, and does it have DNS servers?
//! * which interface owns the default route for IPv4 and for IPv6?
//! * is IPv6 enabled on a physical adapter while the tunnel has no IPv6
//!   default route, i.e. would IPv6 leave outside the VPN?
//!
//! Everything is read-only except [`cleanup_adapter`], which removes only
//! routes and DNS settings that belong to the ByMeVPN adapter.

use windows_sys::Win32::NetworkManagement::IpHelper as ip;
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC};

use crate::netcfg::{self, ADAPTER_ALIAS};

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

/// True when an adapter other than the tunnel has IPv6 configured and the
/// tunnel does not own the IPv6 default route.
///
/// Link-local addresses are included on purpose: the check then answers "is
/// IPv6 a live path on this machine" and can never under-report a leak.
pub fn ipv6_leak(adapter: &AdapterState) -> bool {
    let Some(tunnel) = adapter.luid else {
        return physical_ipv6_present(None);
    };
    if let Some(owner) = default_route_luid(AF_INET6 as u16) {
        if owner == tunnel {
            return false;
        }
    }
    physical_ipv6_present(Some(tunnel))
}

/// LUID of the lowest-metric default route for one address family.
pub fn default_route_luid(family: u16) -> Option<u64> {
    let mut table: *mut ip::MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    let status = unsafe { ip::GetIpForwardTable2(family, &mut table) };
    if status != ERROR_SUCCESS || table.is_null() {
        return None;
    }
    let mut best: Option<(u32, u64)> = None;
    unsafe {
        let entries = (*table).NumEntries as usize;
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), entries);
        for row in rows {
            if row.DestinationPrefix.PrefixLength != 0 {
                continue;
            }
            let luid = row.InterfaceLuid.Value;
            if luid == 0 {
                continue;
            }
            let metric = row.Metric;
            if best.map(|(value, _)| metric < value).unwrap_or(true) {
                best = Some((metric, luid));
            }
        }
        ip::FreeMibTable(table as *mut core::ffi::c_void);
    }
    best.map(|(_, luid)| luid)
}

/// True when the tunnel adapter owns the default route for both families.
pub fn tunnel_owns_defaults(adapter: &AdapterState) -> (bool, bool) {
    let Some(luid) = adapter.luid else {
        return (false, false);
    };
    (
        default_route_luid(AF_INET as u16) == Some(luid),
        default_route_luid(AF_INET6 as u16) == Some(luid),
    )
}

/// Removes ByMeVPN routes and resets the adapter's DNS. Never touches another
/// interface.
pub fn cleanup_adapter() -> (u32, bool) {
    let routes = netcfg::remove_adapter_routes().unwrap_or(0);
    let dns = netcfg::reset_adapter_dns().is_ok();
    (routes, dns)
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
