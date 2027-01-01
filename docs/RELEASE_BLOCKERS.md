# Release blockers — ByMeVPN for Windows

**Updated:** 2026-12-30  
**Candidate version:** 0.0.17  
**Decision:** NO-GO for a stable release. The candidate must remain a draft prerelease until the P0 acceptance evidence is attached.

## Source-verified in the current candidate

- The Tauri/WebView application manifest is `asInvoker`; ordinary application startup does not request administrator privileges.
- A separate privileged Windows service owns Xray, Wintun, routes, DNS and Windows Filtering Platform (WFP) operations.
- The service exposes a typed, authenticated local IPC protocol rather than arbitrary shell or route commands.
- The UI distinguishes the saved Kill Switch preference from the service's live WFP state. The saved preference is applied before the next tunnel starts.
- Auto-reconnect is a separate preference from launch-time auto-connect. It uses a bounded retry schedule and checks for a public route before attempting a new session.
- Xray, Wintun, GeoIP and GeoSite are verified against pinned SHA-256 values before use.
- Windows RU direct-route entries include the current Android financial-service domains.
- Frontend state, localization, server profile selection, subscription/account presentation, settings, protection, latency, VPN health and reconnect policy have separate modules. Tauri command implementations are separated into auth/session, catalog, billing, tunnel, settings persistence and desktop modules. The main UI orchestrator and Windows tunnel configuration remain substantial files.

These are source and CI observations, not proof of leak-free traffic on user machines.

## Open release blockers

1. **Network correctness on real Windows 10/11.** Capture adapter state, IPv4/IPv6 routes, DNS servers, public egress and independent resolver traffic for every supported protocol on Wi-Fi and Ethernet. Repeat with IPv6 available/unavailable, WAN loss, handover, sleep/resume and reboot.
2. **Kill Switch acceptance.** Verify WFP fail-closed behavior while the tunnel is lost, the endpoint changes, the service stops/crashes and the machine sleeps. Confirm cleanup and `own=0` after uninstall on real Windows hosts, not only the hosted self-test.
3. **Service lifecycle and IPC review.** Complete signed-service installation, SID/ACL/impersonation review, multi-user behavior, crash recovery, interrupted install/rollback and clean-machine tests.
4. **Account and payment acceptance.** Verify email/Telegram/Google sign-in and abort paths, session revocation, the 7-day / 10 ₽ trial, 2/5/10-device plans, YooKassa webhooks, refunds, auto-renewal and device-limit enforcement against the intended backend. No UI success state may substitute for provider/backend confirmation.
5. **Authenticode.** Verify the final GUI, service, standalone `Uninstall.exe` and payload installer with `Get-AuthenticodeSignature`. Main-branch CI signs only when both certificate and password secrets are configured; otherwise the artifact is unsigned. SHA-256 checksums establish file integrity, not publisher identity or SmartScreen reputation.
6. **Performance and UX.** Measure startup/connect latency, throughput, packet loss, idle CPU/RAM, 100 reconnect cycles and 24-hour stability on a defined Windows reference machine. Complete screenshot/DPI, keyboard and screen-reader acceptance against Android.
7. **Release operations.** Attach actual test evidence, release-owner approval, staged rollout and rollback instructions before removing the draft/prerelease status.

## Release policy

Passing GitHub Actions, a successful installer smoke test or a valid checksum does not clear the hardware and distribution blockers. Do not describe this candidate as stable, leak-proof, production-ready or equivalent to the Android VPN until [the production release gate](PRODUCTION_RELEASE_GATE.md) is fully evidenced.
