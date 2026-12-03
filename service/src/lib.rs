//! ByMeVPN privileged Windows service.
//!
//! The process exists for one reason: the desktop client must not run with
//! administrator rights. Everything that genuinely needs elevation lives here
//! and is reachable only through typed messages on a local named pipe:
//!
//! * the Windows Filtering Platform kill switch ([`killswitch`]),
//! * the endpoint allowlist the switch depends on,
//! * network recovery for the ByMeVPN adapter (`netcfg`, Windows only),
//! * the pipe transport and caller authentication (`ipc`, Windows only).
//!
//! Modules that hold decisions ([`protocol`], [`killswitch::plan`],
//! [`killswitch::state`], [`endpoint`]) are platform neutral so they can be
//! unit tested on any host.

pub mod audit;
pub mod endpoint;
pub mod killswitch;
pub mod pathmatch;
pub mod protocol;

#[cfg(windows)]
pub mod host;
#[cfg(windows)]
pub mod ipc;
#[cfg(windows)]
pub mod netcfg;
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
