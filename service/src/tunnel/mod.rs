//! The VPN engine.
//!
//! The desktop client cannot create an adapter, change a route, touch DNS or
//! start a VPN process. It sends a session description, and this module builds
//! the configuration, verifies the binaries, supervises the process and proves
//! the result.
//!
//! * [`config`] — the generated core configuration and its fixed invariants.
//! * [`spec`] — validation of the only tunnel description the client may send.
//! * [`pins`] — the pinned hashes of the engine binaries.
//! * [`engine`] — lifecycle, evidence, retries (Windows).
//! * [`install`] — the service-owned copy of the engine binaries (Windows).
//! * [`integrity`] — hashing and the client image check (Windows).
//! * [`netcheck`] — adapter, route and DNS evidence (Windows).
//! * [`process`] — the supervised child process and its job (Windows).

pub mod config;
pub mod pins;
pub mod spec;

#[cfg(windows)]
pub mod engine;
#[cfg(windows)]
pub mod install;
#[cfg(windows)]
pub mod integrity;
#[cfg(windows)]
pub mod netcheck;
#[cfg(windows)]
pub mod process;
