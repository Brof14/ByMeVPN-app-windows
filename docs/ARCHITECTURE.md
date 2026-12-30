# Architecture — ByMeVPN for Windows

Windows uses Tauri 2, Rust, WebView2 and a separate LocalSystem service. Android is the source of truth for shared product behavior and design tokens; Windows adapts navigation and window behavior to desktop while retaining the same core product states.

## Runtime boundaries

```text
WebView (ui/)
  ├─ core/
  │    state.js             shared frontend state
  │    i18n.js              RU / EN product copy
  │    bridge.js            one Tauri invoke boundary
  ├─ features/
  │  ├─ account/
  │  │    snapshot-controller.js  coalesced account/device refreshes
  │  ├─ protection/
  │  │    controller.js           Kill Switch preference and live WFP state
  │  ├─ settings/
  │  │    controller.js           validated preference persistence
  │  ├─ servers/
  │  │    latency-presentation.js server latency states
  │  ├─ access/
  │  │    presentation.js         subscription/trial presentation
  │  ├─ vpn/
  │  │    auto-reconnect.js        cancellable bounded-backoff recovery
  │  │    health-controller.js     lifecycle, hidden-window recovery
  │  └─ winter/
  │       winter.js                isolated seasonal layer
  └─ app.js                 screen orchestration and remaining handlers
        │ typed Tauri commands
        ▼
ByMeVPN.exe (standard user, asInvoker)
  ├─ src-tauri/src/main.rs  app lifecycle, tray, native watchdog, handlers
  ├─ src-tauri/src/service.rs
  │    account/session API, settings, plans/payments, VPN coordination
  ├─ src-tauri/src/vpn_engine.rs
  │    typed client for the service pipe
  └─ src-tauri/src/protection.rs
       service status / Kill Switch client
        │ typed IPC, authenticated peer, protocol v3
        ▼
ByMeVPNService.exe (LocalSystem)
  ├─ host.rs / ipc/         SCM lifecycle and authenticated IPC server
  ├─ runtime.rs             command dispatcher and status
  ├─ tunnel/engine.rs       Xray lifecycle, routes and health
  ├─ tunnel/config.rs       validated Xray config and routing rules
  ├─ tunnel/integrity.rs    Xray/Wintun/GeoIP/GeoSite verification
  ├─ protector.rs           Kill Switch lifecycle
  ├─ wfp.rs                 owned Windows Filtering Platform filters
  └─ netcfg.rs              adapter, routes and DNS cleanup
```

The WebView never receives a generic elevation primitive. The service accepts a closed command enum and a typed tunnel specification; it does not accept a client-supplied Xray JSON document, arbitrary path, process command or shell string.

## Frontend loading order

The actual WebView and the Node test harness load the same ordered classic-script modules:

1. `ui/core/state.js` — `window.ByMeVPNState`.
2. `ui/core/i18n.js` — `window.ByMeVPNI18N`.
3. `ui/core/bridge.js` — `window.ByMeVPNInvoke`; refuses to simulate VPN/auth when Tauri is unavailable.
4. `ui/features/servers/latency-presentation.js` and `features/access/presentation.js` — pure product presentation.
5. `ui/features/protection/controller.js` and `features/settings/controller.js` — settings and Kill Switch boundaries.
6. `ui/features/account/snapshot-controller.js` — coalesced account refresh with session/device-generation guards.
7. `ui/features/vpn/health-controller.js` and `features/vpn/auto-reconnect.js` — foreground/background health and bounded recovery.
8. `ui/features/winter/winter.js` — isolated seasonal behavior.
9. `ui/app.js` — screen orchestration and remaining user actions.

`ui/styles/tokens.css` holds Android V2 design tokens. `styles.css`, `mobile-parity.css` and `desktop-layout.css` consume them. Seasonal decoration remains a separate layer and must not become a dependency of core layout or connection state.

The app entrypoint remains longer than desirable. Further extraction should follow feature boundaries with explicit state ownership and updated tests; avoid splitting into shallow single-use wrapper modules.

## VPN connection lifecycle

1. Capture the current account/session generation and acquire the connection gate.
2. Verify active subscription status and obtain the backend-owned server session.
3. Read validated user options: Russian bypass, DNS mode, ad blocking, split-tunnel process paths and Kill Switch preference.
4. Build a typed `TunnelSpec`; the privileged service validates every accepted field and creates the Xray config itself.
5. Run a bounded TUN-free preflight through the selected server before changing system routes.
6. If Kill Switch is requested, the service resolves the endpoint and arms/verifies WFP before the tunnel can report protection.
7. Start Xray and wait for the TUN adapter and required routes. Verify the actual traffic path and IPv6 protection separately.
8. Record the active tunnel only while the same auth generation remains current.

A running Xray process alone is not a connected/protected state. Inconclusive traffic proof must remain unverified; a confirmed routing bypass is handled fail-closed.

## Kill Switch lifecycle

The persisted UI preference and actual WFP state are separate:

- Enabling while disconnected saves the preference only. The next VPN start prepares the endpoint and arms the filter plan.
- Enabling while connected goes through `Tunnel::set_kill_switch(true)`; the service requires a connected/repairing tunnel and a prepared endpoint, then arms and verifies WFP before updating its tunnel report.
- If the user changes the preference while the tunnel is in `starting`, the UI sends the command to the service instead of treating the tunnel as offline. The service operation lock serializes it behind tunnel start, after which the same lifecycle owner arms and verifies WFP.
- Disabling routes through the same lifecycle owner and removes only ByMeVPN-owned filters.
- On normal stop, Xray is stopped and network routes/adapter state are restored before the service disarms the Kill Switch.
- A failed route/DNS restore leaves the tunnel in `Failed` and keeps WFP filters in place. A failed adapter-table query is not treated as adapter absence.
- `TunnelReport.kill_switch` and `KillSwitchView.blocking` track filters that may still block; `KillSwitchView.requested` tracks user intent. A failed disarm can therefore have `requested=false` while `blocking=true`.
- Start, stop, Kill Switch disable, endpoint clear, watchdog reconcile and service shutdown all use the ordered lifecycle: restore adapter routes and DNS first, remove only ByMeVPN-owned filters second. A failed cleanup prevents the next tunnel start.
- `Tunnel::reconcile_protection` serializes watchdog and IPC reconciliation under the same operation mutex as manual settings, connect and disconnect. It re-reads current WFP state only after acquiring that mutex; a stale status snapshot cannot race with a user enabling the switch. A healthy connection with the switch disabled remains connected.

## Recovery

- The service watchdog supervises the Xray process, adapter and tunnel routes.
- The app's auto-reconnect controller starts only after a confirmed disconnect, uses bounded backoff and cancels on explicit connect/disconnect/server selection or when disabled.
- A native watchdog emits `vpn-watchdog-disconnected` so a hidden/tray WebView can re-read the authoritative service state without running the full UI polling loop constantly.
- Recovery is not guaranteed while the network or subscription/API is unavailable.

## Routing data and parity

GeoIP/GeoSite data is pinned to Android 0.0.28's immutable data release `202612290344` and both SHA-256 hashes are verified before use. Windows also contains Android's direct-route exceptions for Russian country TLDs and major financial endpoints. These routes intentionally bypass the VPN; the UI must not imply that directly routed traffic is protected by the tunnel.

## Release boundary

The release workflow remains draft/prerelease unless both the release-owner approval variable and a trusted Authenticode certificate are present. Green source CI does not prove DNS/IPv4/IPv6 leak freedom, physical network handover, sleep/resume or sustained reliability. See `docs/PRODUCTION_RELEASE_GATE.md` and `docs/RELEASE_ACCEPTANCE_MATRIX.md`.
