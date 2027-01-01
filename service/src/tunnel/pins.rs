//! SHA-256 pins for the VPN engine binaries.
//!
//! This is the only place the expected hashes are written down. The desktop
//! crate's `build.rs` reads the value from this file, so a build cannot ship a
//! client that trusts an engine the service would refuse.
//!
//! Xray and Wintun are hash-pinned binaries. GeoIP and GeoSite are pinned to
//! the same immutable Loyalsoldier data release used by the Android client.
//! The setup script verifies every asset before the installer can ship it.

/// Official Xray core, Windows x64.
pub const XRAY_SHA256: &str = "d5b558191cccb1e92a5772b68b8cab67717b26f634b0f15153215f65ae982a7e";
/// Official Wintun driver library.
pub const WINTUN_SHA256: &str = "e5da8447dc2c320edc0fc52fa01885c103de8c118481f683643cacc3220dafce";
/// Android-aligned immutable GeoIP/GeoSite data release.
pub const ROUTING_DATA_RELEASE: &str = "202612290344";
/// SHA-256 of the GeoIP database used by Android 0.0.28.
pub const GEOIP_SHA256: &str = "ee2eef2e340ee28729eb2a81929e20fc4662a98151f893f1a04bf4b275606ffc";
/// SHA-256 of the GeoSite database used by Android 0.0.28.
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
        assert_eq!(GEOIP_SHA256.len(), 64);
        assert_eq!(GEOSITE_SHA256.len(), 64);
        assert_eq!(ROUTING_DATA_RELEASE, "202612290344");
    }
}
