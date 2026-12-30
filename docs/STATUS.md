# ByMeVPN Windows — implementation status

**Updated:** 2026-12-30  
**Windows source version:** `0.0.16`  
**Android product baseline:** `0.0.28` (`Brof14/ByMeVPN-app`, main)  
**Current work:** draft PR [#40 — Android V2 parity and Windows lifecycle hardening](https://github.com/Brof14/ByMeVPN-app-windows/pull/40)  
**Release classification:** experimental preview / **NO-GO for stable public distribution**.

This file replaces earlier November status snapshots. It describes the current source direction, not a certification of a working VPN on every Windows machine.

## Changes in the current parity branch

### VPN and network behavior
- Windows routing data is pinned to the same immutable GeoIP/GeoSite release as Android 0.0.28: `202612290344`. Both files have explicit SHA-256 pins and are verified during runtime preparation, service installation and engine integrity checks.
- Direct-route exceptions include the Russian finance domains and country TLDs used by Android: Sberbank, Tinkoff/T-Bank, VTB, Alfa-Bank, MOEX, SPB Exchange, `.ru`, `.рф`, `.su` and regional Russian TLDs.
- Manual Kill Switch operations go through the tunnel lifecycle owner. Enabling requires a connected/repairing tunnel and a prepared endpoint; an in-flight start is serialized with the same service lock so the preference cannot be silently deferred to a later connection. An endpoint alone is not enough to arm WFP.
- The user's Kill Switch preference is persisted independently from the active kernel-filter state. When enabled while disconnected, it is applied during the next VPN start. When enabled on an active tunnel, the service arms and verifies WFP immediately.
- Tunnel shutdown releases Xray, restores the adapter/routes/DNS, then removes the owned WFP filters. Route/DNS cleanup errors or an inconclusive adapter-table read keep WFP in place and prevent a replacement tunnel from starting.
- Internal cleanup follows `blocking`, not only the user's `requested` flag: a failed disarm can clear user intent while residual kernel filters remain. Stop, reconnect, watchdog reconciliation and service shutdown retry the full ordered cleanup.
- Watchdog and IPC reconciliation now enter one tunnel-mutex-protected coordinator; it cannot act on a stale WFP snapshot after a manual settings change, and it leaves a healthy unprotected connection running.
- Auto-reconnect is enabled by default to match Android. A confirmed drop starts bounded backoff; explicit user actions cancel it. A native watchdog can signal the WebView while the window is hidden in the tray.
- Automatic retries are availability behavior, not a guarantee of uninterrupted service. They require a valid subscription, reachable API, eligible server and a usable physical network.

### Desktop UI and structure
- Shared Android V2 design tokens now define the base surfaces, text, borders, typography and blue/cyan/mint accents for Windows.
- Legacy neon colors have been removed from the primary stylesheets; the unused `ui/reference.css` has been deleted.
- Frontend state, RU/EN copy and the native boundary live in `ui/core/state.js`, `ui/core/i18n.js` and `ui/core/bridge.js`.
- Account/device snapshot coalescing, Kill Switch state, settings persistence, latency/access presentation, VPN health/reconnect and winter behavior are isolated under `ui/features/`.
- The account snapshot controller rejects stale-session responses and prevents older device responses from overwriting a newer device generation.
- Test harnesses load the same ordered modules as the actual Tauri WebView.
- The old monolithic `ui/app.js` remains large and is a tracked structural debt; this branch is a controlled first decomposition, not a claim that the entire frontend has been rewritten.

### Release and security discipline
- The GUI remains `asInvoker`; the LocalSystem service owns privileged tunnel, route, DNS and WFP operations.
- The stable release workflow is gated by both an explicit repository variable `BYMEVPN_WINDOWS_RELEASE_APPROVED=true` and a configured trusted Authenticode certificate. Otherwise a tagged build remains a draft prerelease.
- The installer, GUI and service are currently unsigned. SHA-256 does not provide publisher identity.

## CI evidence and limits

GitHub Actions runs against each branch commit. Earlier commits passed the frontend job and Windows service/WFP integration job; later commits have additional controller, design-token and regression-test changes and must be judged by the latest PR run, not by an older green SHA. The service self-test exercises real WFP filter install/block/remove mechanics and the IPC self-test now refuses enablement without a live tunnel. Neither proves live VPN traffic safety on a customer's Windows machine. See the latest PR checks for the current automated result.

## Remaining acceptance blockers

1. **Real Windows 10/11 network acceptance:** every supported protocol on Wi-Fi and Ethernet, DNS over UDP/TCP, IPv4/IPv6 egress, sleep/resume, adapter handover, Xray/WebView/service termination and cleanup.
2. **Kill Switch hardware scenarios:** WFP behavior under route changes, power transitions, crashes and uninstall must be recorded on controlled real hardware.
3. **Reliability:** 100 connect/disconnect/reconnect/server-switch cycles and a 24-hour soak with route/DNS/egress evidence.
4. **Visual parity:** screenshot comparison with Android 0.0.28 across all screens and states at 800×590, 960×700 and 1920×1080; DPI 100/150/200%; RU/EN/System languages.
5. **Accessibility:** keyboard-only navigation, focus restoration, screen reader semantics and contrast.
6. **Performance:** measured cold-start p95, idle CPU/RAM, frame pacing, throughput, packet loss and process/thread/handle counts on a named reference PC.
7. **Backend acceptance:** email/Telegram/Google sign-in, one-time 7-day / 10 RUB introductory offer, pricing, renewal, device limits, YooKassa invoice fulfillment and cancellation with a controlled account.
8. **Authenticode:** configure a publicly trusted code-signing certificate and verify the GUI, service and final installer signatures.

Until these are evidenced and approved by the release owner, Windows remains an experimental preview. It must not be described as fully equivalent to Android or production-ready.
