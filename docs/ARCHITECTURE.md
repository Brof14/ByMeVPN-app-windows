# Architecture — ByMeVPN for Windows

Tauri 2 application: a Rust core (`src-tauri/src`) and a plain HTML/CSS/module
JavaScript interface (`ui/`). The backend owns every privileged or
security-sensitive decision; the WebView renders state and calls named Tauri
commands.

## Modules

| Module | Responsibility |
| --- | --- |
| `main.rs` | Application entry, tray, command registration, native watchdog loop, exit cleanup. |
| `service.rs` | Account/session API, settings, VPN lifecycle, cancellation, health status. Known long file; new behaviour belongs in a focused module. |
| `api_transport.rs` | HTTPS/Rustls transport, base-URL selection, account-deletion header. |
| `google_desktop.rs` | Desktop Google OAuth with PKCE S256 and a loopback callback page. |
| `tun_health.rs` | Read-only Windows route/DNS inspection, cleanup of ByMeVPN-owned routes, sanitized log diagnosis, IPv6 leak classification. |
| `egress.rs` | External-IP probes, protocol-outbound HTTPS latency, tunnel proof classification. |
| `latency.rs` | Bounded server latency measurements (TCP connect, HTTPS through the tunnel). |
| `vpn_engine.rs` | Client side of the service tunnel API: status, tunnel start/stop, prewarm and diagnostics. No privileged operation. |
| `service_health.rs` | Checks the installed service and engine components through the pipe. |
| `net_watch.rs` | Detects physical interface changes and prompts an immediate re-probe. |
| `updater.rs` / `update_state.rs` | GitHub release check, SHA-256 verification, host allowlist, installer hand-off and post-update recovery record. |
| `protection.rs` | Client side of the service pipe: typed `kill_switch_status` / `kill_switch_set` commands, endpoint handoff on connect, release on disconnect and exit. No privileged operation. |
| `support_report.rs` | Builds the redacted support report (states and timings only). |
| `repair.rs` | User-triggered network/VPN repair entry point. |
| `installed_apps.rs` | Registry/program-folder catalog for split tunneling. |
| `window_layout.rs` | Caps the initial window to 70 % of the monitor work area. |
| `tray.rs` | Tray icon, state-dependent menu and connect/disconnect action. |
| `process_util.rs` | Installed-version lookup, PID liveness and elevated installer launch. |

Xray configuration building, integrity verification, process supervision and the kill-on-close job object live in the service crate (`service/src/tunnel/`), not in the desktop crate.

## Connection lifecycle

1. Acquire the connection gate; reset the cancellation flag for this attempt.
2. Verify the subscription with the account generation captured at start.
3. Resolve the runtime directory and verify Xray/Wintun hashes.
4. Build the Xray config and a credential-free preflight config.
5. Run a bounded preflight through the selected outbound with **no TUN**.
6. Launch Xray under the Job Object; install TUN routes and the attestation
   listener.
7. Collect the tunnel proof and poll Windows routes for a bounded handoff
   window (2.2 s). Definite breakage rolls back; an inconclusive proof keeps
   the tunnel as *unverified*.
8. Store `ActiveTunnel` with `egress_verified`, `ipv6_protected` and the proof.
9. The 2-second watchdog re-probes every 20 s, reconnects with bounded
   backoff, and repairs the network after a drop.

Cancellation is cooperative: `vpn_stop` sets the cancel flag, waits for the
gate, stops the process and hands route cleanup to one background task.
`vpn_status` deliberately does not hold the connection gate, so disconnect is
never delayed by a health probe.

## Privileged service (`service/`)

A separate crate with no Tauri dependency, built as `ByMeVPNService.exe` and
installed by the NSIS hooks.

| Module | Responsibility |
| --- | --- |
| `protocol.rs` | Framing (4-byte length + JSON, 16 KiB cap), version, the closed command enum, argument validation, replay guard, status view. |
| `endpoint.rs` | Bounded DNS resolution of the VPN endpoint (max 8 addresses). |
| `killswitch/plan.rs` | Pure filter plan: family-split block, tunnel/loopback/DHCP/endpoint permits, DNS-bypass block, stable derived filter keys. |
| `killswitch/state.rs` | `disabled → arming → active → recovering → disabled` plus `failed` and `recovery_required`; `Active` only after verification. |
| `wfp.rs` | WFP engine: persistent provider/sublayer, transaction, install, enumeration, verification, removal by provider only. |
| `netcfg.rs` | Adapter LUID lookup, DNS reset and route removal scoped to the `ByMeVPN` adapter. |
| `ipc/` | Pipe transport with deadlines, peer SID/image authentication, handshake, command dispatch, client for tests. |
| `runtime.rs` | Single owner of the filter set: arm, disarm, reconcile, persisted endpoint and status. |
| `host.rs` | SCM registration, recovery actions, `--install` / `--uninstall` / `--wfp-selftest` / `--ipc-selftest`. |

Design rationale and the physical acceptance checklist:
[docs/WINDOWS_SERVICE_AND_KILL_SWITCH.md](WINDOWS_SERVICE_AND_KILL_SWITCH.md).

## Trust boundaries

- WebView → Rust commands: allowlisted commands with typed arguments.
- Rust (service) → Xray: the configuration is built inside the service from
  the typed tunnel description; no client-supplied document reaches the core.
- Rust (app) → service: one local pipe, typed commands only, pinned client
  image, SID and replay checks on the service side. A compromised client cannot
  turn the pipe into an elevation primitive.
- Rust (service) → Windows: the service creates and removes the TUN adapter
  through the verified core, arms the WFP kill switch, and reads adapter, route
  and DNS state through the IP Helper API. No shell or PowerShell from the
  WebView, and no elevated process in the app.
- Rust → backend: HTTPS with Rustls, JWT in memory/Credential Manager, account
  generation checks around every protected retry.
- Rust → updates: GitHub HTTPS release API, host allowlist, SHA-256.

## Elevation

The desktop manifest requests `asInvoker`. Every privileged operation lives in
`ByMeVPNService.exe`, which the installer registers once:

| Layer | Owner | Privilege |
|---|---|---|
| Window, account, catalogue, settings | `ByMeVPN.exe` | standard user |
| Core process, TUN adapter, routes, DNS | `ByMeVPNService.exe` | LocalSystem |
| WFP kill switch | `ByMeVPNService.exe` | LocalSystem |
| Engine binaries | `%ProgramData%\ByMeVPN\engine` | writable by SYSTEM/administrators only |

The app cannot create an adapter, change a route, write DNS, start the core or
touch WFP: it sends a `TunnelSpec` (the backend session plus the user's own
options) and receives the service's measured status. `service/src/tunnel/`
holds the engine (config, launch, supervision, integrity, network inspection),
`service/src/protector.rs` the kill switch, `service/src/runtime.rs` the command
dispatcher, and `src-tauri/src/vpn_engine.rs` the client side of the pipe.

## Known structural debt

`service.rs` (~3,700 lines) and `ui/app.js` (~6,400 lines) are long-file
findings under the deslop-please rules. Splitting them requires updating the
source-contract tests that read those exact files, so it is tracked as a
dedicated refactor rather than mixed into security fixes.
