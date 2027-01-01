# Android ↔ Windows parity: 1 January 2027

## Source revisions

- Windows base before this work: dbe9eb61dcb0a6dcaafb2dbe0c1f5de4393f9355.
- Android reference inspected on 1 January 2027: f4624a20a0681fcb60d9e183b3b8fd314c480f03.
- Windows changes are prepared in branch refactor/android-parity-2026-12-30.

## Synchronized behavior

### Settings

- autoReconnect defaults to true, independently of autoConnect. The latter remains opt-in and does not start a VPN session when the app launches.
- killSwitch is a validated, persisted boolean preference. It is not a substitute for live WFP state: the service remains authoritative for whether protection is currently active.
- Windows retries only after a confirmed tunnel drop, while the preference is enabled and the current account has active entitlement.

### Reconnect policy

The schedule matches Android ReconnectPolicy.RETRY_BACKOFF_MS:

| Attempt | Delay |
| ---: | ---: |
| 1 | 1.5 s |
| 2 | 3 s |
| 3 | 6 s |
| 4 | 12 s |
| 5+ | 20 s |

Windows checks for a public IPv4 route with GetBestInterface before attempting a connection. This is a route-presence hint, not proof of internet reachability; periods without a route do not consume a retry attempt. Manual actions, disabling the preference and changing account session cancel pending retries.

### Automatic server selection

Windows mirrors the current Android primary-node selection policy:

- Fresh measured nodes are ordered by latency and load; only nodes within max(25 ms, best latency / 4) are eligible for the balanced cluster.
- The cluster prefers one server per country before filling remaining slots, and is capped at three nodes.
- A stable per-installation UUID is read from the same native app-data file already used for API device identity. Java/Kotlin-compatible string hashing chooses one node deterministically, spreading installations across the fast country-diverse cluster.
- If no fresh successful probe exists, healthy candidates are ordered by load and country before the same installation-specific selection.

Windows starts one explicit primary server per session. Android additionally builds a bounded secondary Xray least-ping outbound pool from previously cached compatible session configurations; Windows does not yet reproduce that multi-outbound pool. The primary server distribution is aligned, but dynamic multi-outbound balancing remains a documented parity gap.

### Direct routing

Windows preserves existing Windows-specific direct domains and adds the current Android list, including:

sberbank.com, tinkoff.com, tbank.tech, vtb.com, alfabank.com, moex.com, spbexchange.com.

### GeoIP / GeoSite

Windows uses the same data release and SHA-256 values as Android:

| Asset | Release | SHA-256 |
| --- | --- | --- |
| geoip.dat | 202612290344 | ee2eef2e340ee28729eb2a81929e20fc4662a98151f893f1a04bf4b275606ffc |
| geosite.dat | 202612290344 | ec84273c9e8512618f0d0afd3b582034b35748b64d903990ba48eb7e9af694dd |

The PowerShell runtime setup downloads these independently from Xray's archive. The service verifies the file size and SHA-256 again before allowing the engine to start.

### Visual tokens

Windows now uses Android's current base palette:

- Canvas #0A0F16, surface #121C26, elevated surface #1D2A35.
- Brand blue #1989C5, sky #49BFCC, mint #3AC7A8, bright mint #65D7AE.
- Text #F3F5F7 / #A8B2BC.

The token check is source-level. It does not claim screenshot-level or pixel-level equivalence.

## Still not accepted

- Full feature-by-feature parity across all Android screens and edge states.
- Android's secondary Xray least-ping outbound pool and in-session multi-outbound balancing.
- Full feature-level decomposition of `ui/app.js` remains open; Tauri command logic has been split into auth, catalogue, billing, tunnel, settings and desktop modules.
- Generated shared Kotlin/CSS token source.
- Windows 10/11 physical acceptance for IPv4/IPv6, DNS, sleep/resume, adapter handover, WFP Kill Switch, 100 cycles and 24-hour soak.
- Publicly trusted Authenticode signing.

The production release gate remains NO-GO until the required evidence exists.

## Frontend module boundaries

The Windows UI uses a single state store and IPC bridge, RU/EN/system localization, and isolated controllers for account snapshots, settings, protection, split tunneling, server catalog/list/selection/failover, billing/access view models (including subscription expiry math), VPN health, automatic reconnect, in-app updates and seasonal presentation. `ui/app.js` remains the DOM and native-command orchestrator; its full auth/commerce/VPN lifecycle decomposition is still open. The Tauri command layer has separate modules for auth/session, catalog, billing, settings persistence, tunnel lifecycle and desktop integration, with shared infrastructure and re-exports in `service.rs`. Android-aligned design tokens are maintained in `ui/styles/tokens.css` and consumed by the base and layout stylesheets.
