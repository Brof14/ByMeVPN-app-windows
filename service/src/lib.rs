//! ByMeVPN privileged Windows service.
//!
//! The process exists for one reason: the desktop client must not run with
//! administrator rights. Everything that genuinely needs elevation lives here
//! and is reachable only through typed messages on a local named pipe:
//!
//! * the Windows Filtering Platform kill switch ([`killswitch`], [`protector`]),
//! * the endpoint allowlist the switch depends on,
//! * the VPN engine: TUN lifecycle, core supervision, routes and DNS, retries
//!   ([`tunnel`]),
//! * the pipe transport and caller authentication ([`ipc`], Windows only).
//!
//! Modules that hold decisions ([`protocol`], [`killswitch::plan`],
//! [`killswitch::state`], [`endpoint`], [`tunnel::config`], [`tunnel::spec`])
//! are platform neutral so they can be unit tested on any host.

pub mod audit;
pub mod endpoint;
pub mod errors;
pub mod killswitch;
pub mod logging;
pub mod pathmatch;
pub mod paths;
pub mod protocol;
pub mod tunnel;

#[cfg(windows)]
pub mod acl;
#[cfg(windows)]
pub mod host;
#[cfg(windows)]
pub mod ipc;
#[cfg(windows)]
pub mod netcfg;
#[cfg(windows)]
pub mod protector;
#[cfg(windows)]
pub mod runtime;
#[cfg(windows)]
pub mod wfp;

/// Name the service registers under with the Service Control Manager.
pub const SERVICE_NAME: &str = "ByMeVPNService";
/// Human readable name shown in `services.msc`.
pub const SERVICE_DISPLAY_NAME: &str = "ByMeVPN network protection";
/// Version reported over IPC; the client refuses a mismatch.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
