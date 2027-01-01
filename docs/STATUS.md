# ByMeVPN Windows — implementation status

**Updated:** 2027-01-01  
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
- Frontend boundaries include an IPC bridge, state store, RU/EN/system localization, account snapshot, settings, protection, split-tunnel, authenticated server/pricing catalog, server list/selection/failover, access/billing view models, a pure subscription-expiry clock, VPN health/auto-reconnect and the dedicated native update lifecycle controller. `ui/app.js` remains the application orchestrator; auth/commerce/VPN lifecycle extraction is still partial.
- Tauri command implementation is split into `service/auth.rs`, `catalog.rs`, `billing.rs`, `tunnel.rs`, `settings_store.rs` and `desktop.rs`; tests live in `service/tests.rs`. `service.rs` is the shared state/API layer and re-export facade.
- The 900-line Xray configuration regression suite is isolated in `service/src/tunnel/config/tests.rs`; production config builders remain separate from test fixtures.
- CI contracts cover frontend behavior, settings validation, routing-data pins, installer packaging, service IPC and WFP self-tests.

## Current acceptance state

- Frontend syntax and contract suite: passed on the current modular-service candidate branch.
- Windows service, IPC and WFP integration: passed on the preceding candidate commit, including WFP IPv4/IPv6 enforcement, named-pipe operations, engine integrity and uninstall cleanup. The current module-extraction head is being revalidated.
- Backend Cargo check/unit tests and final installer build: pending on the current head; do not treat the previous installer artifact as the module-extraction build.
- The previous CI installer was built from an earlier commit and is not the final candidate artifact.
- Authenticode: not established by PR builds when repository certificate secrets are unavailable. A release must report whether signing was configured.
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
