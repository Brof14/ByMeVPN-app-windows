# Windows release blockers and rollout requirements

**Current classification:** experimental preview. The source tree contains a privileged service, WFP-backed Kill Switch, Xray/Wintun tunnel and typed IPC. These components are source- and CI-checked; that does not constitute real-machine security acceptance.

## Remaining release blockers

1. **Hardware acceptance:** no complete evidenced Windows 10/11 matrix for every supported protocol, Wi-Fi/Ethernet, DNS UDP/TCP, IPv4/IPv6 egress, sleep/resume, adapter handover, forced process termination, install/uninstall, 100 cycles and a 24-hour soak.
2. **Authenticode:** installer, GUI and service have no trusted publisher signature. SmartScreen and publisher-trust acceptance is outstanding.
3. **Product and backend acceptance:** email/Telegram/Google sign-in, current 7-day / 10 RUB introductory offer, subscription renewal, plans, device limits, YooKassa webhook and invoice fulfillment must be tested end to end using a controlled account.
4. **Visual acceptance:** compare current Android 0.0.28 and Windows screens at 800×590, 960×700 and 1920×1080 with DPI 100/150/200%, RU/EN/System languages, keyboard and screen-reader access.
5. **Performance acceptance:** record cold-start p95, idle CPU/RAM, animation frame pacing, throughput, packet loss and process/thread/handle counts on a named reference PC.
6. **Documentation and release approval:** keep the release gate and acceptance artifacts current; only a named release owner may enable public publication after all evidence is attached.

## Engineering safeguards

- The desktop app uses `asInvoker`; installation of the LocalSystem service requires a one-time elevated installer action.
- The service owns Xray, Wintun, routes, DNS and WFP. Never move these privileged operations back into the WebView.
- GeoIP/GeoSite hashes and the Russian direct-route exceptions are synchronized with the Android baseline.
- Kill Switch user preference and actual kernel filter state are separate. A disconnected preference is applied before the next tunnel starts; an active tunnel updates the service lifecycle immediately.
- Auto-reconnect is enabled by default to match Android. Manual actions cancel retries, and the native watchdog signals the hidden WebView when the tunnel drops.
- CI must keep frontend contract tests, Rust tests, service WFP/IPC integration, runtime integrity checks and installer smoke tests green.

## Distribution policy

The release workflow remains draft/prerelease by default. It requires both:
- repository variable `BYMEVPN_WINDOWS_RELEASE_APPROVED=true`, set only after the hardware and product acceptance evidence is reviewed; and
- a trusted `WINDOWS_CERTIFICATE_BASE64` secret, used to Authenticode-sign the GUI, service and final installer.

A green build is not permission to publish a stable release.
