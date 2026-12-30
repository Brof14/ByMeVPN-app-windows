# Security policy — ByMeVPN for Windows

**Classification:** experimental preview. This document describes implemented controls and unverified assumptions; it is not a security certification.

## Reporting vulnerabilities

Contact **support@bymevpn.space** with the affected app version and a reproducible description. Do not publish suspected credential exposure, traffic leaks or privilege-escalation issues. Never send passwords, access tokens, subscription URLs or VPN keys.

## Implemented controls

- Account credentials are stored through Windows Credential Manager rather than in the WebView, settings JSON or command-line arguments.
- The GUI manifest requests `asInvoker`. A separate LocalSystem service owns privileged VPN operations.
- The app and service communicate through an authenticated local named pipe with peer-image verification, SID checks, bounded frames, a fresh session nonce and typed commands. The service does not accept a shell command, executable path or caller-supplied raw Xray document.
- Xray and Wintun are hash-pinned. GeoIP and GeoSite are pinned to Android's immutable routing-data release and verified before publication/use.
- The service generates and validates Xray configuration from the backend session and bounded settings. Unsupported combinations fail closed.
- The engine supervises Xray, checks adapter and route state, and uses an authenticated loopback traffic proof. A running process alone is not proof of a protected tunnel.
- WFP filters belong to ByMeVPN-owned provider/sublayer identifiers. The service reads the installed set back before it reports the Kill Switch as active.
- Manual Kill Switch changes and every internal disable path go through the tunnel lifecycle. Route deletion and DNS restoration are checked before WFP removal; if either fails while the adapter remains, filters stay installed and a replacement tunnel is refused.
- The service distinguishes user intent (`requested`) from possible kernel blocking (`blocking`). A failed disarm may leave `requested=false` while `blocking=true`; the watchdog and service shutdown retry removal rather than treating that state as disabled.
- Watchdog and IPC reconciliation take the same operation mutex as connect/disconnect and read WFP state under that lock, preventing a stale snapshot from disarming a newly enabled Kill Switch. A healthy connection with protection disabled is not stopped by reconciliation.
- A failed or inconclusive Windows adapter-table read is not proof of adapter absence, so it cannot authorize WFP removal.
- The desktop client uses bounded automatic-reconnect backoff after a confirmed tunnel drop. A manual connect/disconnect cancels the pending retry. The native watchdog can notify a hidden/tray window without running the full UI polling loop constantly.
- HTTPS certificate verification is enabled. External payment destinations are checked before the native app opens them.

## Known limitations — do not infer guarantees

- **Authenticode is conditional:** when a trusted PFX is configured in GitHub Secrets, the workflow signs the GUI and service before packaging, then signs the completed installer after the payload is appended. Without that secret, artifacts remain unsigned. A SHA-256 checksum does not establish publisher identity. Do not disable Windows security controls.
- **No full physical-machine acceptance evidence:** Windows 10/11 Wi-Fi/Ethernet, DNS UDP/TCP, IPv4/IPv6 egress, sleep/resume, adapter handover, forced process termination, install/uninstall and sustained-load scenarios remain required.
- **Kill Switch has not been certified on real machines:** CI validates WFP/IPC mechanisms, not every possible Windows route transition or power state.
- **Performance is not yet benchmarked against a defined reference PC:** startup p95, idle CPU/RAM, frame pacing, throughput, packet loss and long-running resource counts need recorded measurements.
- **Protocol compatibility is bounded by the pinned Xray version and the session builder.** A synthetic config acceptance test does not prove that every production server profile works.
- **Auto-reconnect is an availability feature, not a guarantee of uninterrupted service.** It depends on a valid subscription, reachable API, eligible server and a usable physical network.
- **Russian direct-route exceptions deliberately bypass the VPN.** Traffic routed directly is not protected by the VPN tunnel. Users who need full tunneling must disable the Russian bypass setting.
- **No absolute zero-log or anonymity guarantee is made.** Do not infer this from encryption or the absence of local browsing history.

## Release gate

A stable public release is blocked until the complete [production release gate](docs/PRODUCTION_RELEASE_GATE.md) and [acceptance matrix](docs/RELEASE_ACCEPTANCE_MATRIX.md) are passed with evidence, an Authenticode certificate is configured, and the release owner explicitly approves publication. Until then, releases remain draft prereleases.
