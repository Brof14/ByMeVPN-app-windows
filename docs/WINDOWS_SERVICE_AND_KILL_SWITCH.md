# Windows service, IPC and kernel Kill Switch

This document describes the current source architecture. It distinguishes source-level controls and CI mechanisms from physical Windows acceptance, which remains outstanding.

## 1. Process split

| Component | Identity | Responsibility |
|---|---|---|
| `ByMeVPN.exe` | Signed-in user, `asInvoker` | Account, subscriptions, UI, local preferences and typed service requests |
| `ByMeVPNService.exe` | `LocalSystem`, Windows Service Control Manager | Xray/Wintun lifecycle, system routes, DNS, health checks and WFP |
 
The desktop client does not create a TUN adapter, write system routes/DNS or manipulate WFP. It sends a typed tunnel specification and displays the service's reported state.

## 2. IPC trust boundary

The service uses a local named pipe and protocol version **3**. Each request is subject to:
- pipe ACL and rejection of remote clients;
- caller SID and executable-image verification against the installed client policy;
- protocol-version, bounded-frame and typed-command validation;
- a nonce-bound session and replay/sequence protection.

The command enum is closed. It includes status/diagnostics/logs, Kill Switch set/reconcile, endpoint set/clear, network recovery, prewarm, tunnel probe/start/stop and tunnel repair. The pipe is not a general-purpose command runner or elevation oracle.

## 3. Tunnel and Kill Switch

The service generates Xray configuration from the typed backend session and validated options. The client cannot submit raw Xray JSON.

When a user enables the Kill Switch:
- while disconnected, the app persists the preference; the filter plan is not armed without a prepared tunnel endpoint;
- while connected/repairing, `Tunnel::set_kill_switch(true)` requires the active lifecycle and its prepared endpoint, updates the protector, verifies the WFP filter plan and only then marks the tunnel report armed;
- a request to arm with only an endpoint but no active tunnel is rejected.

WFP filters use ByMeVPN-owned provider/sublayer identifiers. The service creates and verifies the plan, enumerates its own filters and removes only its own objects. IPv4 and IPv6 policy are handled explicitly; DNS outside the tunnel is covered by the protection plan.

Normal shutdown order:
1. stop the managed Xray child;
2. restore the ByMeVPN adapter and its routes/DNS;
3. disarm the Kill Switch only after network restoration;
4. report the final state.

If route deletion or DNS restoration fails while the adapter still exists, shutdown remains in `Failed`, returns an explicit network-cleanup error and keeps WFP in place. If Windows cannot enumerate the adapter table, that is **not** treated as proof that the adapter disappeared. A later stop, reconnect, watchdog reconcile or service-shutdown retry repeats cleanup before attempting to remove filters.

The internal `TunnelReport.kill_switch` tracks whether filters may still block traffic; it is deliberately not the same as the user's persisted preference or `KillSwitchView.requested`. The `blocking` state remains authoritative when a disarm partially fails and `requested` has already been cleared.

All watchdog and IPC reconciliation enters `Tunnel::reconcile_protection`, which takes the same tunnel operation mutex as connect, stop and manual Kill Switch changes. It reads the current protector state only after acquiring that lock, so a stale `requested=false` snapshot cannot disarm a switch that the user has just enabled. A healthy connected tunnel without Kill Switch remains running; a failed/repairing state with residual filters goes through full route/DNS cleanup before WFP removal. `EndpointSet`, `EndpointClear` and `KillSwitchReconcile` cannot bypass this lifecycle.

## 4. Self-tests and what they prove

The CI service job runs separate checks:

- `--wfp-selftest`: uses a documentation-range target on the disposable Windows runner, installs and verifies real WFP filters, checks that the target is blocked for IPv4/IPv6, then removes filters and verifies reachability is restored and no owned filters remain.
- `--ipc-selftest`: exercises the authenticated pipe and endpoint command, then proves a Kill Switch enable request is refused without a real active tunnel and that no filters remain installed.
- Service installation/status/pipe tests and a different-executable refusal test verify the service boundary.
- Installer smoke tests install, inspect runtime/service state and uninstall the package.

The IPC self-test intentionally does **not** arm a real block-all plan without a live VPN tunnel. The WFP self-test separately validates filter install/remove mechanics. Neither test substitutes for the full physical acceptance matrix.

## 5. Physical acceptance still required

On controlled Windows 10/11 hardware or VM, record results for:
- Wi-Fi and Ethernet, IPv4-only, IPv6-only and dual-stack links;
- DNS over UDP/TCP during connect, failure, reconnection and disconnect;
- sleep/resume, network handover and DHCP renewal;
- forced Xray, GUI and service termination;
- Kill Switch enable/disable, route changes, reboot and uninstall;
- all supported VPN protocols against real backend sessions;
- 100 connection/server-switch cycles and a 24-hour soak.

No leak-free or production-ready claim is made until those scenarios have actual artifacts and a named release-owner approval.

## 6. Distribution

The GUI, service and installer currently have no trusted Authenticode signature. The release workflow therefore creates a draft prerelease unless both:
- repository variable `BYMEVPN_WINDOWS_RELEASE_APPROVED=true`; and
- secret `WINDOWS_CERTIFICATE_BASE64` is configured.

SHA-256 checksums help detect modified artifacts when compared with a trusted checksum; they do not prove publisher identity.
