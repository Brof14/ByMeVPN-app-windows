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
| `tun_config.rs` | Builds and validates Xray configurations (VLESS/Reality/gRPC/XHTTP/WS/HTTPUpgrade, Hysteria2) and the one-session attestation inbound. |
| `tun_health.rs` | Read-only Windows route/DNS inspection, cleanup of ByMeVPN-owned routes, sanitized log diagnosis, IPv6 leak classification. |
| `egress.rs` | External-IP probes, protocol-outbound HTTPS latency, tunnel proof classification. |
| `tunnel_runtime.rs` | SHA-256 verification of the bundled Xray and Wintun binaries. |
| `windows_job.rs` | Kill-on-close Job Object ownership of the Xray child process. |
| `net_watch.rs` | Detects physical interface changes and prompts an immediate re-probe. |
| `updater.rs` | GitHub release check, SHA-256 verification, host allowlist, silent NSIS install. |
| `installed_apps.rs` | Registry/program-folder catalog for split tunneling. |
| `window_layout.rs` | Caps the initial window to 70 % of the monitor work area. |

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

## Trust boundaries

- WebView → Rust commands: allowlisted commands with typed arguments.
- Rust → Xray: generated configuration only; no frontend-supplied config.
- Rust → Windows: read-only inspection PowerShell for routes/DNS, plus cleanup
  scoped to the `ByMeVPN` adapter. No arbitrary shell or PowerShell from the
  WebView.
- Rust → backend: HTTPS with Rustls, JWT in memory/Credential Manager, account
  generation checks around every protected retry.
- Rust → updates: GitHub HTTPS release API, host allowlist, SHA-256.

## Known structural debt

`service.rs` (~3,700 lines) and `ui/app.js` (~5,200 lines) are long-file
findings under the deslop-please rules. Splitting them requires updating the
source-contract tests that read those exact files, so it is tracked as a
dedicated refactor rather than mixed into security fixes.
