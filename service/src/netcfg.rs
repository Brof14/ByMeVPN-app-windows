//! Privileged network operations for the ByMeVPN adapter.
//!
//! Every function is scoped to the adapter named [`ADAPTER_ALIAS`]: routes are
//! deleted only when their interface LUID is that adapter's, and DNS is reset
//! only on it. Wi-Fi, Ethernet, Hyper-V and VPN adapters belonging to other
//! products are never enumerated for change.

use std::net::IpAddr;
use windows_sys::Win32::NetworkManagement::IpHelper as ip;
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

/// Friendly name Xray gives the Wintun adapter.
pub const ADAPTER_ALIAS: &str = "ByMeVPN";

const ERROR_SUCCESS: u32 = 0;
const NO_ERROR: u32 = 0;
const DNS_INTERFACE_SETTINGS_VERSION: u32 = 1;
const IF_OPER_STATUS_UP: i32 = 1;

/// Returns the adapter LUID if the ByMeVPN adapter exists and is up.
pub fn adapter_luid() -> Option<u64> {
    let mut buffer: Vec<u8> = vec![0; 16 * 1024];
    let mut size = buffer.len() as u32;
    let flags = ip::GAA_FLAG_INCLUDE_PREFIX | ip::GAA_FLAG_SKIP_ANYCAST;
    for _ in 0..3 {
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
            break;
        }
        if status == 111 {
            // ERROR_BUFFER_OVERFLOW: retry with the reported size.
            buffer.resize(size as usize, 0);
            continue;
        }
        return None;
    }

    let mut current = buffer.as_ptr() as *const ip::IP_ADAPTER_ADDRESSES_LH;
    while !current.is_null() {
        let adapter = unsafe { &*current };
        let name = unsafe { wide_to_string(adapter.FriendlyName) };
        if name.eq_ignore_ascii_case(ADAPTER_ALIAS) {
            let up = adapter.OperStatus == IF_OPER_STATUS_UP;
            if !up {
                return None;
            }
            return luid_value(adapter.Luid);
        }
        current = adapter.Next;
    }
    None
}

/// True when the adapter exists, regardless of link state.
pub fn adapter_present() -> bool {
    adapter_luid().is_some()
}

/// Clears DNS servers on the ByMeVPN adapter so Windows falls back to the
/// adapter's own DHCP/DNS configuration.
pub fn reset_adapter_dns() -> Result<(), String> {
    let luid = adapter_luid().ok_or_else(|| "Сетевой адаптер ByMeVPN не найден.".to_string())?;
    let mut guid: windows_sys::core::GUID = unsafe { std::mem::zeroed() };
    let luid_struct = NET_LUID_LH { Value: luid };
    let status = unsafe { ip::ConvertInterfaceLuidToGuid(&luid_struct, &mut guid) };
    if status != NO_ERROR {
        return Err("Не удалось определить сетевой адаптер ByMeVPN.".to_string());
    }
    let mut empty = [0u16; 1];
    let settings = ip::DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION,
        Flags: ip::DNS_SETTING_NAMESERVER as u64,
        Domain: std::ptr::null_mut(),
        NameServer: empty.as_mut_ptr(),
        SearchList: std::ptr::null_mut(),
        RegistrationEnabled: 0,
        RegisterAdapterName: 0,
        EnableLLMNR: 0,
        QueryAdapterName: 0,
        ProfileNameServer: std::ptr::null_mut(),
    };
    let status = unsafe { ip::SetInterfaceDnsSettings(guid, &settings) };
    if status != ERROR_SUCCESS {
        return Err("Не удалось вернуть настройки DNS для VPN.".to_string());
    }
    Ok(())
}

/// Deletes routes that belong to the ByMeVPN adapter. Returns how many were
/// removed. Routes on every other interface are left alone.
pub fn remove_adapter_routes() -> Result<u32, String> {
    let Some(luid) = adapter_luid() else {
        return Ok(0);
    };
    let mut table: *mut ip::MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    let status = unsafe { ip::GetIpForwardTable2(AF_UNSPEC, &mut table) };
    if status != ERROR_SUCCESS || table.is_null() {
        return Err("Не удалось прочитать таблицу маршрутов.".to_string());
    }
    let mut removed = 0u32;
    let mut first_error = None;
    {
        let entries = unsafe { (*table).NumEntries as usize };
        let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), entries) };
        for row in rows {
            let row_luid = unsafe { row.InterfaceLuid.Value };
            if row_luid != luid {
                continue;
            }
            let status = unsafe { ip::DeleteIpForwardEntry2(row) };
            if status == ERROR_SUCCESS || status == 1168 {
                // 1168 = ERROR_NOT_FOUND, already gone. A concurrent route
                // cleanup must not turn into a false failure.
                removed += 1;
            } else if first_error.is_none() {
                first_error = Some(status);
            }
        }
    }
    unsafe { ip::FreeMibTable(table as *mut core::ffi::c_void) };
    match first_error {
        None => Ok(removed),
        Some(code) => {
            crate::audit::line(&format!("route cleanup failed: status={code}"));
            Err("Windows не разрешила удалить оставшиеся маршруты ByMeVPN.".to_string())
        }
    }
}

/// True when the adapter already carries a default route for `family`.
pub fn adapter_has_default_route(family: IpAddr) -> bool {
    let Some(luid) = adapter_luid() else {
        return false;
    };
    let mut table: *mut ip::MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    let family_code = match family {
        IpAddr::V4(_) => windows_sys::Win32::Networking::WinSock::AF_INET,
        IpAddr::V6(_) => windows_sys::Win32::Networking::WinSock::AF_INET6,
    } as u16;
    let status = unsafe { ip::GetIpForwardTable2(family_code, &mut table) };
    if status != ERROR_SUCCESS || table.is_null() {
        return false;
    }
    let mut found = false;
    {
        let entries = unsafe { (*table).NumEntries as usize };
        let rows = unsafe { std::slice::from_raw_parts((*table).Table.as_ptr(), entries) };
        for row in rows {
            let row_luid = unsafe { row.InterfaceLuid.Value };
            if row_luid != luid {
                continue;
            }
            let prefix = row.DestinationPrefix.PrefixLength;
            if prefix == 0 {
                found = true;
                break;
            }
        }
    }
    unsafe { ip::FreeMibTable(table as *mut core::ffi::c_void) };
    found
}

fn luid_value(luid: NET_LUID_LH) -> Option<u64> {
    let value = unsafe { luid.Value };
    if value == 0 {
        None
    } else {
        Some(value)
    }
}

/// Copies a NUL-terminated UTF-16 string.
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
