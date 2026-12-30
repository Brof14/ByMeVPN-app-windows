//! SHA-256 pins for VPN engine binaries and routing databases.
//!
//! Expected hashes and the GeoIP/GeoSite data release are recorded here. The
//! desktop crate's `build.rs` reads the binary pins so a build cannot ship a
//! client that trusts an engine the service would refuse. Routing-data pins
//! are also read by the runtime setup script and verified again by the service.
//!
//! `xray.exe` is the official Xray 26.10.31 Windows executable; `wintun.dll`
//! is the official Wintun release that ships with it. Both are downloaded by
//! `scripts/setup-runtime.ps1`, which verifies the upstream archive first.

/// Official Xray core, Windows x64.
pub const XRAY_SHA256: &str = "d5b558191cccb1e92a5772b68b8cab67717b26f634b0f15153215f65ae982a7e";
/// Official Wintun driver library.
pub const WINTUN_SHA256: &str = "e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce";
/// GeoIP/GeoSite release shared with the Android build.
pub const ROUTING_DATA_RELEASE: &str = "202612290344";
/// SHA-256 of Loyalsoldier GeoIP data for the pinned routing-data release.
pub const GEOIP_SHA256: &str = "ee2eef2e340ee28729eb2a81929e20fc4662a98151f893f1a04bf4b275606ffc";
/// SHA-256 of Loyalsoldier GeoSite data for the pinned routing-data release.
pub const GEOSITE_SHA256: &str = "ec84273c9e8512618f0d0afd3b582034b35748b64d903990ba48eb7e9af694dd";
/// File name of the VPN core inside the engine directory.
pub const XRAY_FILE: &str = "xray.exe";
/// File name of the TUN driver library inside the engine directory.
pub const WINTUN_FILE: &str = "wintun.dll";
/// GeoIP database the routing rules resolve `geoip:*` names against. The core
/// looks it up beside itself, so it has to live in the engine directory.
pub const GEOIP_FILE: &str = "geoip.dat";
/// GeoSite database the routing rules resolve `geosite:*` names against.
pub const GEOSITE_FILE: &str = "geosite.dat";
/// Smallest plausible size of either database. The shipped files are many
/// megabytes; anything this small cannot be the real data and would leave
/// every `geoip:`/`geosite:` rule unresolvable.
pub const MIN_DATA_BYTES: u64 = 64 * 1024;

/// True when `hash` is the pinned official Xray executable.
pub fn is_official_xray(hash: &str) -> bool {
    hash == XRAY_SHA256
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pinned_xray_hash_is_official() {
        assert!(is_official_xray(XRAY_SHA256));
        assert!(!is_official_xray(&"0".repeat(64)));
        assert!(!is_official_xray(""));
        assert_eq!(XRAY_SHA256.len(), 64);
        assert_eq!(WINTUN_SHA256.len(), 64);
        assert_eq!(ROUTING_DATA_RELEASE, "202612290344");
        assert_eq!(GEOIP_SHA256.len(), 64);
        assert_eq!(GEOSITE_SHA256.len(), 64);
    }
}
