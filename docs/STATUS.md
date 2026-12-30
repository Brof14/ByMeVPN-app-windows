# ByMeVPN Windows — implementation status

**Updated:** 2026-12-30  
**Source version:** 0.0.17  
**Release classification:** Experimental candidate / draft prerelease only. **Not production-ready.**

## Current implementation

- Tauri 2 desktop application running with an `asInvoker` manifest.
- Separate privileged Windows service for Xray, Wintun, routes, DNS and WFP Kill Switch.
- Typed local IPC between the desktop process and the service.
- Pinned Xray/Wintun binaries and separate SHA-256 pins for GeoIP/GeoSite routing data.
- RU direct-routing policy updated with Android financial-service domains.
- Persisted Kill Switch preference separated from live WFP status; preference is applied before the next tunnel start.
- Optional automatic reconnect, independent from launch-time auto-connect, with 1.5 / 3 / 6 / 12 / 20 second backoff and route-presence gating.
- Android-aligned design tokens in `ui/styles/tokens.css`, consumed by shared base, parity and desktop styles.
- Frontend boundaries now include an IPC bridge, state store, RU/EN/system localization, account snapshot, settings, protection, server latency, VPN health and automatic reconnect controllers. `ui/app.js` remains the application orchestrator; the refactor is partial, not complete.
- CI contracts cover frontend behavior, settings validation, routing-data pins, installer packaging, service IPC and WFP self-tests.

## Current acceptance state

- Source-level JavaScript checks and frontend contract tests: verified by the current CI run.
- Windows service, IPC and WFP integration job: verified by CI.
- Backend Rust unit tests: verified by CI.
- Installer build, install/uninstall smoke test and runtime-hash publication: passed in CI run [#52779746041](https://github.com/Brof14/ByMeVPN-app-windows/actions/runs/52779746041).
- Installer package: `ByMeVPN_0.0.17_x64-setup.exe`; SHA-256 verified against the included `SHA256SUMS.txt` file (34,517,762 bytes).
- Authenticode: not tested in the pull-request build; signing is intentionally skipped when repository secrets are unavailable to PR workflows. The main-branch preview will report whether a certificate pair is configured.
- Real Windows 10/11 network acceptance: not completed.
- Stable release approval: not granted.

## Required before stable release

1. Real packet-capture and DNS/IP egress checks for each supported protocol, IPv4/IPv6, Wi-Fi/Ethernet, network handover and sleep/resume.
2. WFP Kill Switch fail-closed testing during service/Xray crashes and tunnel loss; verify safe cleanup after uninstall.
3. Clean-machine install, rollback, multi-user and service-crash acceptance on Windows 10 and Windows 11.
4. End-to-end account, entitlement, 7-day / 10 ₽ trial, payment, renewal and device-limit validation.
5. Authenticode signatures from a publicly trusted certificate and verification on clean machines.
6. Performance, DPI/accessibility, 100-cycle reconnect and 24-hour soak evidence.
7. Written release-owner approval and staged rollout/rollback plan.

See [the production release gate](PRODUCTION_RELEASE_GATE.md), [the acceptance matrix](RELEASE_ACCEPTANCE_MATRIX.md) and [the blockers](RELEASE_BLOCKERS.md). CI success alone does not establish a leak-free VPN.
