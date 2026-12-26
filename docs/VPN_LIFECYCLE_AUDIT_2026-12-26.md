# Windows VPN lifecycle audit — 2026-12-26

## Scope

Reviewed the desktop VPN lifecycle across the Tauri command layer, the privileged
Windows service client, the service watchdog, the WebView status poller, account
session restoration, and the Windows release workflow.

## Confirmed failure paths

1. A failed desktop-to-service status request was converted to
   `connected = false` through `.ok().flatten().map(...).unwrap_or(false)`.
   The outer two-second watchdog could then interpret an unavailable pipe as a
   tunnel drop and schedule another VPN start.
2. The WebView had a separate drop handler that issued `vpn_stop` and then
   `toggleVpn(true)`, while the native watchdog already owned automatic
   recovery. These two supervisors could race, revoke a server session, and
   create a second session for the same client.
3. Every 20-second status cycle could run a public egress check. Temporary DNS,
   proxy, or probe-service failures contributed to a desktop-side restart
   decision even though the privileged service separately supervised Xray,
   Wintun, and Windows routes.
4. App startup unconditionally called network recovery, and process exit
   unconditionally stopped the service-owned tunnel. This allowed GUI lifetime
   and a transient app restart to interrupt a connection that belonged to the
   Windows service.
5. The desktop client treated both HTTP 401 and HTTP 403 from the refresh
   endpoint as an invalid refresh credential and erased the saved token pair.
   ByMeVPN's refresh endpoint uses HTTP 401 for expired/revoked credentials and
   HTTP 503 for temporary backend/DB failures; a 403 is not sufficient proof
   that local credentials should be deleted.
6. The account restore screen fell back to the normal sign-in form after a
   temporary API failure even though the saved credentials had not been
   cleared. This looked like an account logout to the user.

## Changes in this patch

- Status treats service IPC failure and in-flight `probing`/`stopping` phases as
  unknown states. Neither observation can trigger a duplicate start or clear an
  existing tunnel. No tunnel
  metadata is discarded, no server session is revoked, and the watchdog skips
  that tick.
- The WebView only reflects reconnect state. It no longer issues its own
  stop/start pair after a drop. Windows service recovery remains the single
  owner of Xray repair and bounded retry behavior.
- Public egress checks are reduced to a 60-second interval and only a proven
  routing bypass can trigger the desktop-side fail-closed stop. A single
  unavailable probe, a proxy timeout, or a TUN probe miss cannot stop a tunnel.
- Startup network cleanup checks authoritative service state before modifying
  routes. A live or repairing tunnel is left untouched.
- Closing the GUI no longer stops or disarms the Windows service tunnel. A
  service-owned connection can be reflected in the UI after the GUI restarts.
- Only HTTP 401 invalidates the stored refresh session. HTTP 403, 429, 5xx and
  transport failures preserve credentials and are surfaced as recoverable API
  errors.
- Account restoration failures now use a dedicated saved-session recovery
  screen. The user can retry account verification and can still disconnect an
  active VPN without waiting for the account API.
- Account snapshot reads that do not depend on one another are performed in
  parallel, reducing startup latency.

## Safety and verification limits

The UI cannot prevent physical link loss, Windows shutdown, driver failure,
power loss, or a remote VPN server outage. The privileged service can repair
process and route failures while Windows and the service remain operational;
it cannot guarantee zero packet loss or uninterrupted traffic under every
external condition.

CI validates Rust compilation/tests, frontend contracts, Windows service/IPC
integration, WFP tests, runtime integrity, installer packaging, and install/
uninstall behavior. It does not replace acceptance tests on physical Windows
10/11 devices across Wi-Fi/Ethernet changes, DNS/IPv6, sleep/wake, and forced
process termination. This build remains a prerelease until those checks pass.
