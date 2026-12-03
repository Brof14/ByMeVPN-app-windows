//! Windows Filtering Platform engine for the kill switch.
//!
//! Scope rules, all structural:
//!
//! * the engine is opened without `FWPM_SESSION_FLAG_DYNAMIC`, so our filters
//!   are persistent kernel objects and keep blocking if this process dies;
//! * every object we create carries our provider key, and removal enumerates
//!   by that provider only. No other provider's filters, no Windows Firewall
//!   rules and no system policy is touched;
//! * a re-arm runs inside one WFP transaction: the old set is deleted and the
//!   new set added atomically, so there is no moment with less protection;
//! * installation is followed by enumeration. `verify` compares the keys the
//!   kernel reports with the plan; the state machine only reaches `Active`
//!   when that comparison matches.

use std::fmt;
use std::net::IpAddr;
use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::{LocalFree, HANDLE};
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform as wfp;

use crate::killswitch::plan::{Family, Policy, Rule, RuleKind};

/// Provider that owns every object this service creates.
pub const PROVIDER_GUID: GUID = GUID::from_u128(0xa7c4_e6b0_3d2a_4f6b_9e81_5b8c_2d1f_4a70);
/// Sublayer that holds our filters.
pub const SUBLAYER_GUID: GUID = GUID::from_u128(0xa7c4_e6b0_3d2a_4f6b_9e81_5b8c_2d1f_4a71);

const RPC_C_AUTHN_WINNT: u32 = 10;
const ERROR_SUCCESS: u32 = 0;

const IPPROTO_UDP: u8 = 17;
const DHCPV4_CLIENT_PORT: u16 = 68;
const DHCPV4_SERVER_PORT: u16 = 67;
const DHCPV6_CLIENT_PORT: u16 = 546;
const DHCPV6_SERVER_PORT: u16 = 547;
const DNS_PORT: u16 = 53;

/// A failed WFP call. The raw code is for the service log and CI; the
/// `Display` text is what a user may see, so it carries no codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WfpError {
    pub operation: &'static str,
    pub code: u32,
}

impl fmt::Display for WfpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Не удалось применить защиту сети.")
    }
}

impl std::error::Error for WfpError {}

fn check(operation: &'static str, code: u32) -> Result<(), WfpError> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(WfpError { operation, code })
    }
}

/// Result of enumerating our own filters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterEvidence {
    pub installed: u32,
    pub expected: u32,
    /// True only when the kernel's key set equals the plan's key set.
    pub verified: bool,
}

/// Owns the WFP engine handle. WFP engine handles are documented as usable
/// from any thread in the process, so the type is `Send`/`Sync`; the runtime
/// still serialises calls behind its own state lock.
pub struct Engine {
    handle: HANDLE,
    provider: GUID,
}

unsafe impl Send for Engine {}
unsafe impl Sync for Engine {}

impl Engine {
    /// Opens the filter engine for persistent objects.
    pub fn open() -> Result<Self, WfpError> {
        let mut handle: HANDLE = std::ptr::null_mut();
        let session: wfp::FWPM_SESSION0 = unsafe { std::mem::zeroed() };
        // A zeroed session has flags == 0: persistent, not dynamic.
        let status = unsafe {
            wfp::FwpmEngineOpen0(
                std::ptr::null(),
                RPC_C_AUTHN_WINNT,
                std::ptr::null(),
                &session,
                &mut handle,
            )
        };
        check("open-engine", status)?;
        if handle.is_null() {
            return Err(WfpError {
                operation: "open-engine",
                code: 0,
            });
        }
        Ok(Self {
            handle,
            provider: PROVIDER_GUID,
        })
    }

    /// Installs the plan atomically and returns how many rules it added.
    pub fn install(&self, policy: &Policy, plan: &[Rule]) -> Result<u32, WfpError> {
        self.in_transaction(|engine| {
            engine.delete_own_filters()?;
            engine.ensure_provider()?;
            engine.ensure_sublayer()?;
            for rule in plan {
                engine.add_rule(policy, rule)?;
            }
            Ok(plan.len() as u32)
        })
    }

    /// Removes every filter and the sublayer that this provider owns.
    /// Nothing else is enumerated for deletion.
    pub fn remove_all_own(&self) -> Result<u32, WfpError> {
        self.in_transaction(|engine| {
            let removed = engine.delete_own_filters()?;
            let mut key = SUBLAYER_GUID;
            let status = unsafe { wfp::FwpmSubLayerDeleteByKey0(engine.handle, &mut key) };
            // A missing sublayer is the desired end state.
            if status != ERROR_SUCCESS && !is_not_found(status) {
                return Err(WfpError {
                    operation: "delete-sublayer",
                    code: status,
                });
            }
            let provider = self.provider;
            let status = unsafe { wfp::FwpmProviderDeleteByKey0(engine.handle, &provider) };
            // The provider is ours, so removing it cannot touch anyone else's
            // objects; a missing provider is equally fine.
            if status != ERROR_SUCCESS && !is_not_found(status) {
                return Err(WfpError {
                    operation: "delete-provider",
                    code: status,
                });
            }
            Ok(removed)
        })
    }

    /// Enumerates our filters and compares them with the plan.
    pub fn verify(&self, plan: &[Rule]) -> Result<FilterEvidence, WfpError> {
        let installed = self.own_filter_keys()?;
        let mut expected: Vec<[u8; 16]> = plan.iter().map(Rule::key).collect();
        expected.sort_unstable();
        let mut actual = installed.clone();
        actual.sort_unstable();
        Ok(FilterEvidence {
            installed: installed.len() as u32,
            expected: expected.len() as u32,
            verified: actual == expected,
        })
    }

    /// Number of filters this provider currently owns.
    pub fn count_own(&self) -> Result<u32, WfpError> {
        Ok(self.own_filter_keys()?.len() as u32)
    }

    /// Number of filters in the whole engine, used by the self test to prove
    /// that removal did not touch another provider's objects.
    pub fn count_all(&self) -> Result<u32, WfpError> {
        let mut enum_handle: HANDLE = std::ptr::null_mut();
        let status = unsafe {
            wfp::FwpmFilterCreateEnumHandle0(self.handle, std::ptr::null(), &mut enum_handle)
        };
        check("enum-create", status)?;
        let mut total = 0u32;
        loop {
            let mut entries: *mut *mut wfp::FWPM_FILTER0 = std::ptr::null_mut();
            let mut returned: u32 = 0;
            let status = unsafe {
                wfp::FwpmFilterEnum0(self.handle, enum_handle, 64, &mut entries, &mut returned)
            };
            if status != ERROR_SUCCESS {
                let _ = unsafe { wfp::FwpmFilterDestroyEnumHandle0(self.handle, enum_handle) };
                return Err(WfpError {
                    operation: "enum-filters",
                    code: status,
                });
            }
            total += returned;
            if !entries.is_null() {
                let mut to_free: *mut core::ffi::c_void = entries as *mut core::ffi::c_void;
                unsafe { wfp::FwpmFreeMemory0(&mut to_free) };
            }
            if (returned as usize) < 64 {
                break;
            }
        }
        let status = unsafe { wfp::FwpmFilterDestroyEnumHandle0(self.handle, enum_handle) };
        check("enum-destroy", status)?;
        Ok(total)
    }

    /// Keys of the filters this provider owns, read from the kernel.
    pub fn own_filter_keys(&self) -> Result<Vec<[u8; 16]>, WfpError> {
        let mut enum_handle: HANDLE = std::ptr::null_mut();
        let status = unsafe {
            wfp::FwpmFilterCreateEnumHandle0(self.handle, std::ptr::null(), &mut enum_handle)
        };
        check("enum-create", status)?;
        let mut keys = Vec::new();
        loop {
            let mut entries: *mut *mut wfp::FWPM_FILTER0 = std::ptr::null_mut();
            let mut returned: u32 = 0;
            let status = unsafe {
                wfp::FwpmFilterEnum0(self.handle, enum_handle, 64, &mut entries, &mut returned)
            };
            if status != ERROR_SUCCESS {
                let _ = unsafe { wfp::FwpmFilterDestroyEnumHandle0(self.handle, enum_handle) };
                return Err(WfpError {
                    operation: "enum-filters",
                    code: status,
                });
            }
            if returned == 0 || entries.is_null() {
                break;
            }
            for index in 0..returned as usize {
                let filter = unsafe { *entries.add(index) };
                if filter.is_null() {
                    continue;
                }
                let provider = unsafe { (*filter).providerKey };
                if provider.is_null() {
                    continue;
                }
                if unsafe { !guid_eq(&*provider, &self.provider) } {
                    continue;
                }
                let raw = unsafe { (*filter).filterKey };
                keys.push(guid_bytes(&raw));
            }
            let mut to_free: *mut core::ffi::c_void = entries as *mut core::ffi::c_void;
            unsafe { wfp::FwpmFreeMemory0(&mut to_free) };
            if (returned as usize) < 64 {
                break;
            }
        }
        let status = unsafe { wfp::FwpmFilterDestroyEnumHandle0(self.handle, enum_handle) };
        check("enum-destroy", status)?;
        Ok(keys)
    }

    fn in_transaction<T>(
        &self,
        body: impl FnOnce(&Self) -> Result<T, WfpError>,
    ) -> Result<T, WfpError> {
        let status = unsafe { wfp::FwpmTransactionBegin0(self.handle, 0) };
        check("txn-begin", status)?;
        match body(self) {
            Ok(value) => {
                let status = unsafe { wfp::FwpmTransactionCommit0(self.handle) };
                if status != ERROR_SUCCESS {
                    unsafe { wfp::FwpmTransactionAbort0(self.handle) };
                    return Err(WfpError {
                        operation: "txn-commit",
                        code: status,
                    });
                }
                Ok(value)
            }
            Err(error) => {
                unsafe { wfp::FwpmTransactionAbort0(self.handle) };
                Err(error)
            }
        }
    }

    /// Registers our provider. WFP refuses a sublayer that names a provider
    /// that does not exist yet, so this must run first in the transaction.
    fn ensure_provider(&self) -> Result<(), WfpError> {
        let mut name = wide("ByMeVPN");
        let mut description = wide("ByMeVPN network protection objects");
        let mut provider: wfp::FWPM_PROVIDER0 = unsafe { std::mem::zeroed() };
        provider.providerKey = self.provider;
        provider.displayData = wfp::FWPM_DISPLAY_DATA0 {
            name: name.as_mut_ptr(),
            description: description.as_mut_ptr(),
        };
        provider.flags = 0;
        provider.serviceName = std::ptr::null_mut();
        let status = unsafe { wfp::FwpmProviderAdd0(self.handle, &provider, std::ptr::null_mut()) };
        if is_already_exists(status) {
            return Ok(());
        }
        check("add-provider", status)
    }

    fn ensure_sublayer(&self) -> Result<(), WfpError> {
        let mut name = wide("ByMeVPN kill switch policy");
        let mut description = wide("Blocks traffic that would bypass the ByMeVPN tunnel");
        let mut provider = self.provider;
        let mut sublayer: wfp::FWPM_SUBLAYER0 = unsafe { std::mem::zeroed() };
        sublayer.subLayerKey = SUBLAYER_GUID;
        sublayer.displayData = wfp::FWPM_DISPLAY_DATA0 {
            name: name.as_mut_ptr(),
            description: description.as_mut_ptr(),
        };
        sublayer.flags = 0;
        sublayer.providerKey = &mut provider;
        // Sublayers are evaluated from the highest weight down. The Windows
        // Firewall sublayer terminates outbound decisions with a permit, so a
        // block in a lower sublayer would never be reached; ours must sort
        // first for the kill switch to actually hold.
        sublayer.weight = 0xFFFF;
        let status = unsafe { wfp::FwpmSubLayerAdd0(self.handle, &sublayer, std::ptr::null_mut()) };
        if is_already_exists(status) {
            return Ok(());
        }
        check("add-sublayer", status)
    }

    fn delete_own_filters(&self) -> Result<u32, WfpError> {
        let mut removed = 0u32;
        for _ in 0..8 {
            let ids = self.own_filter_ids()?;
            if ids.is_empty() {
                return Ok(removed);
            }
            for id in ids {
                let status = unsafe { wfp::FwpmFilterDeleteById0(self.handle, id) };
                if status != ERROR_SUCCESS && !is_not_found(status) {
                    return Err(WfpError {
                        operation: "delete-filter",
                        code: status,
                    });
                }
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn own_filter_ids(&self) -> Result<Vec<u64>, WfpError> {
        let mut enum_handle: HANDLE = std::ptr::null_mut();
        let status = unsafe {
            wfp::FwpmFilterCreateEnumHandle0(self.handle, std::ptr::null(), &mut enum_handle)
        };
        check("enum-create", status)?;
        let mut ids = Vec::new();
        loop {
            let mut entries: *mut *mut wfp::FWPM_FILTER0 = std::ptr::null_mut();
            let mut returned: u32 = 0;
            let status = unsafe {
                wfp::FwpmFilterEnum0(self.handle, enum_handle, 64, &mut entries, &mut returned)
            };
            if status != ERROR_SUCCESS {
                let _ = unsafe { wfp::FwpmFilterDestroyEnumHandle0(self.handle, enum_handle) };
                return Err(WfpError {
                    operation: "enum-filters",
                    code: status,
                });
            }
            if returned == 0 || entries.is_null() {
                break;
            }
            for index in 0..returned as usize {
                let filter = unsafe { *entries.add(index) };
                if filter.is_null() {
                    continue;
                }
                let provider = unsafe { (*filter).providerKey };
                if provider.is_null() || unsafe { !guid_eq(&*provider, &self.provider) } {
                    continue;
                }
                ids.push(unsafe { (*filter).filterId });
            }
            let mut to_free: *mut core::ffi::c_void = entries as *mut core::ffi::c_void;
            unsafe { wfp::FwpmFreeMemory0(&mut to_free) };
            if (returned as usize) < 64 {
                break;
            }
        }
        let status = unsafe { wfp::FwpmFilterDestroyEnumHandle0(self.handle, enum_handle) };
        check("enum-destroy", status)?;
        Ok(ids)
    }

    fn add_rule(&self, policy: &Policy, rule: &Rule) -> Result<(), WfpError> {
        let layer = match rule.family {
            Family::V4 => wfp::FWPM_LAYER_ALE_AUTH_CONNECT_V4,
            Family::V6 => wfp::FWPM_LAYER_ALE_AUTH_CONNECT_V6,
        };
        let mut storage: Vec<Box<Value>> = Vec::new();
        match rule.kind {
            RuleKind::PermitTunnel => {
                if let Some(luid) = policy.tunnel_luid {
                    storage.push(Box::new(Value::U64(luid)));
                }
            }
            RuleKind::PermitEndpoint | RuleKind::PermitLoopback => {
                if let Some(address) = rule.address {
                    storage.push(Box::new(address_value(address, rule.kind)));
                }
            }
            RuleKind::PermitDhcp => {
                storage.push(Box::new(Value::Protocol(IPPROTO_UDP)));
                let (local, remote) = match rule.family {
                    Family::V6 => (DHCPV6_CLIENT_PORT, DHCPV6_SERVER_PORT),
                    Family::V4 => (DHCPV4_CLIENT_PORT, DHCPV4_SERVER_PORT),
                };
                storage.push(Box::new(Value::U16(local)));
                storage.push(Box::new(Value::U16(remote)));
            }
            RuleKind::BlockDnsBypass => {
                if let Some(luid) = policy.tunnel_luid {
                    storage.push(Box::new(Value::U16(DNS_PORT)));
                    storage.push(Box::new(Value::U64(luid)));
                } else {
                    // Without a tunnel there is no "outside" to distinguish;
                    // the default block already covers DNS.
                    return Ok(());
                }
            }
            RuleKind::BlockAll => {
                if let Some(address) = rule.address {
                    // Scoped block used by the integration self test: only the
                    // documentation range is affected, never the whole host.
                    storage.push(Box::new(address_value(address, rule.kind)));
                } else if let Some(luid) = policy.tunnel_luid {
                    storage.push(Box::new(Value::U64(luid)));
                }
            }
        }

        let mut conditions = Vec::with_capacity(storage.len());
        for (index, value) in storage.iter().enumerate() {
            let (field, match_type) = condition_for(rule, index);
            conditions.push(wfp::FWPM_FILTER_CONDITION0 {
                fieldKey: field,
                matchType: match_type,
                conditionValue: value.condition_value(),
            });
        }

        let mut filter_guid = guid_from_bytes(&rule.key());
        let mut provider = self.provider;
        let mut weight = rule.weight;
        let mut name = wide(rule.id.as_str());
        let mut description = wide(rule.kind.as_str());
        let action_type = if rule.kind.permits() {
            wfp::FWP_ACTION_PERMIT
        } else {
            wfp::FWP_ACTION_BLOCK
        };
        let mut filter: wfp::FWPM_FILTER0 = unsafe { std::mem::zeroed() };
        filter.filterKey = filter_guid;
        filter.displayData = wfp::FWPM_DISPLAY_DATA0 {
            name: name.as_mut_ptr(),
            description: description.as_mut_ptr(),
        };
        filter.flags = 0;
        filter.providerKey = &mut provider;
        filter.layerKey = layer;
        filter.subLayerKey = SUBLAYER_GUID;
        filter.weight = wfp::FWP_VALUE0 {
            r#type: wfp::FWP_UINT64,
            Anonymous: wfp::FWP_VALUE0_0 {
                uint64: &mut weight,
            },
        };
        filter.numFilterConditions = conditions.len() as u32;
        filter.filterCondition = conditions.as_mut_ptr();
        filter.action = wfp::FWPM_ACTION0 {
            r#type: action_type,
            Anonymous: unsafe { std::mem::zeroed() },
        };
        let mut id: u64 = 0;
        let status =
            unsafe { wfp::FwpmFilterAdd0(self.handle, &filter, std::ptr::null_mut(), &mut id) };
        let _ = &mut filter_guid;
        check("add-filter", status)
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { wfp::FwpmEngineClose0(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

/// One condition operand.
///
/// The variants live inside a `Box<Value>`, so the pointers handed to WFP stay
/// valid for the whole `FwpmFilterAdd0` call without any manual allocation.
enum Value {
    U16(u16),
    U64(u64),
    Protocol(u8),
    V4(wfp::FWP_V4_ADDR_AND_MASK),
    V6(wfp::FWP_V6_ADDR_AND_MASK),
}

impl Value {
    /// Builds the union WFP expects for this operand.
    fn condition_value(&self) -> wfp::FWP_CONDITION_VALUE0 {
        match self {
            Value::U16(value) => wfp::FWP_CONDITION_VALUE0 {
                r#type: wfp::FWP_UINT16,
                Anonymous: wfp::FWP_CONDITION_VALUE0_0 { uint16: *value },
            },
            Value::Protocol(value) => wfp::FWP_CONDITION_VALUE0 {
                r#type: wfp::FWP_UINT8,
                Anonymous: wfp::FWP_CONDITION_VALUE0_0 { uint8: *value },
            },
            Value::U64(value) => wfp::FWP_CONDITION_VALUE0 {
                r#type: wfp::FWP_UINT64,
                Anonymous: wfp::FWP_CONDITION_VALUE0_0 {
                    uint64: (value as *const u64) as *mut u64,
                },
            },
            Value::V4(value) => wfp::FWP_CONDITION_VALUE0 {
                r#type: wfp::FWP_V4_ADDR_MASK,
                Anonymous: wfp::FWP_CONDITION_VALUE0_0 {
                    v4AddrMask: (value as *const wfp::FWP_V4_ADDR_AND_MASK)
                        as *mut wfp::FWP_V4_ADDR_AND_MASK,
                },
            },
            Value::V6(value) => wfp::FWP_CONDITION_VALUE0 {
                r#type: wfp::FWP_V6_ADDR_MASK,
                Anonymous: wfp::FWP_CONDITION_VALUE0_0 {
                    v6AddrMask: (value as *const wfp::FWP_V6_ADDR_AND_MASK)
                        as *mut wfp::FWP_V6_ADDR_AND_MASK,
                },
            },
        }
    }
}

/// Builds the address operand for a rule address.
fn address_value(address: IpAddr, kind: RuleKind) -> Value {
    match address {
        IpAddr::V4(v4) => {
            // Loopback permits the whole 127/8 range so any local resolver or
            // proxy address keeps working; other permits are exact.
            let mask = if kind == RuleKind::PermitLoopback {
                0xFF00_0000
            } else {
                u32::MAX
            };
            // `FWP_V4_ADDR_AND_MASK` is documented as host order, so the
            // address must be the numeric value (127.0.0.1 -> 0x7F000001),
            // not the raw network-order bytes. Getting this wrong silently
            // matches a different address and the filter never blocks.
            Value::V4(wfp::FWP_V4_ADDR_AND_MASK {
                addr: u32::from_be_bytes(v4.octets()),
                mask,
            })
        }
        IpAddr::V6(v6) => Value::V6(wfp::FWP_V6_ADDR_AND_MASK {
            addr: v6.octets(),
            prefixLength: if kind == RuleKind::PermitLoopback {
                128
            } else {
                128
            },
        }),
    }
}

/// Condition (field, match type) for the n-th operand of a rule.
fn condition_for(rule: &Rule, index: usize) -> (GUID, wfp::FWP_MATCH_TYPE) {
    match (rule.kind, index) {
        (RuleKind::PermitTunnel, _) => {
            (wfp::FWPM_CONDITION_IP_LOCAL_INTERFACE, wfp::FWP_MATCH_EQUAL)
        }
        (RuleKind::PermitEndpoint, _) | (RuleKind::PermitLoopback, _) => {
            (wfp::FWPM_CONDITION_IP_REMOTE_ADDRESS, wfp::FWP_MATCH_EQUAL)
        }
        (RuleKind::PermitDhcp, 0) => (wfp::FWPM_CONDITION_IP_PROTOCOL, wfp::FWP_MATCH_EQUAL),
        (RuleKind::PermitDhcp, 1) => (wfp::FWPM_CONDITION_IP_LOCAL_PORT, wfp::FWP_MATCH_EQUAL),
        (RuleKind::PermitDhcp, _) => (wfp::FWPM_CONDITION_IP_REMOTE_PORT, wfp::FWP_MATCH_EQUAL),
        (RuleKind::BlockDnsBypass, 0) => (wfp::FWPM_CONDITION_IP_REMOTE_PORT, wfp::FWP_MATCH_EQUAL),
        (RuleKind::BlockDnsBypass, _) => (
            wfp::FWPM_CONDITION_IP_LOCAL_INTERFACE,
            wfp::FWP_MATCH_NOT_EQUAL,
        ),
        (RuleKind::BlockAll, 0) if rule.address.is_some() => {
            (wfp::FWPM_CONDITION_IP_REMOTE_ADDRESS, wfp::FWP_MATCH_EQUAL)
        }
        (RuleKind::BlockAll, _) => (
            wfp::FWPM_CONDITION_IP_LOCAL_INTERFACE,
            wfp::FWP_MATCH_NOT_EQUAL,
        ),
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn guid_bytes(guid: &GUID) -> [u8; 16] {
    let mut bytes = [0u8; 16];
    bytes[0..4].copy_from_slice(&guid.data1.to_le_bytes());
    bytes[4..6].copy_from_slice(&guid.data2.to_le_bytes());
    bytes[6..8].copy_from_slice(&guid.data3.to_le_bytes());
    bytes[8..16].copy_from_slice(&guid.data4);
    bytes
}

fn guid_from_bytes(bytes: &[u8; 16]) -> GUID {
    let mut data4 = [0u8; 8];
    data4.copy_from_slice(&bytes[8..16]);
    GUID {
        data1: u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        data2: u16::from_le_bytes([bytes[4], bytes[5]]),
        data3: u16::from_le_bytes([bytes[6], bytes[7]]),
        data4,
    }
}

fn guid_eq(left: &GUID, right: &GUID) -> bool {
    left.data1 == right.data1
        && left.data2 == right.data2
        && left.data3 == right.data3
        && left.data4 == right.data4
}

fn is_already_exists(status: u32) -> bool {
    status == 0x8032_0009
}

fn is_not_found(status: u32) -> bool {
    // filter-not-found, sublayer-not-found, provider-not-found
    status == 0x8032_0003 || status == 0x8032_0006 || status == 0x8032_0005
}

/// Releases a security descriptor allocated by the SDDL helper. Kept here so
/// the pipe layer does not need to know about `LocalFree`.
pub fn free_security_descriptor(descriptor: *mut core::ffi::c_void) {
    if !descriptor.is_null() {
        unsafe { LocalFree(descriptor) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_conditions_use_host_order() {
        let value = address_value(IpAddr::from([192, 168, 1, 10]), RuleKind::BlockAll);
        match value {
            Value::V4(mask) => assert_eq!(mask.addr, 0xC0A8_010A),
            _ => panic!("IPv4 address must use the v4 operand"),
        }
        let loopback = address_value(IpAddr::from([127, 0, 0, 1]), RuleKind::PermitLoopback);
        match loopback {
            Value::V4(mask) => {
                assert_eq!(mask.addr, 0x7F00_0001);
                assert_eq!(mask.mask, 0xFF00_0000);
            }
            _ => panic!("IPv4 address must use the v4 operand"),
        }
    }

    #[test]
    fn guids_round_trip_through_bytes() {
        for byte in 0u8..4 {
            let mut bytes = [0u8; 16];
            bytes[0] = byte;
            bytes[15] = 0xFF;
            assert!(guid_eq(
                &guid_from_bytes(&bytes),
                &guid_from_bytes(&guid_bytes(&guid_from_bytes(&bytes)))
            ));
        }
    }
}
