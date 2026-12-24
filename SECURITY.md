# Security policy and threat model — ByMeVPN for Windows

**Status: experimental preview.** This document distinguishes implemented controls from claims that still require independent Windows acceptance. It is not a security certification or a guarantee of anonymity.

## Reporting a vulnerability

Email **support@bymevpn.space** with a description and the app version shown in *Support → About*. Do not open a public issue for a suspected leak, credential exposure or privilege-escalation flaw. Never include tokens, subscription URLs or account passwords in a report.

## Implemented controls

The source and automated test suite include the following controls:

- Account tokens are stored through Windows Credential Manager rather than in the WebView, plaintext settings files or command-line arguments.
- Server configuration is created natively from authenticated API data. The WebView cannot submit an arbitrary Xray configuration, executable path, route or WFP rule.
- The packaged Xray and Wintun runtime is pinned by SHA-256 and checked before use.
- The desktop UI runs as a standard Windows user. A separate privileged Windows service owns the tunnel engine, system routes and Windows Filtering Platform policy.
- The service IPC uses a typed command protocol, a restrictive named-pipe ACL, peer identity checks, bounded frames, a fresh session nonce and monotonic request sequencing.
- The WFP kill-switch policy is scoped to ByMeVPN-owned provider and sublayer identifiers. The service reads back its filters before reporting the policy as active.
- Tunnel status depends on service and traffic checks; merely starting the Xray process is not sufficient.
- Update downloads are restricted to approved HTTPS hosts and validated against the SHA-256 published with the release.
- User-facing diagnostics are designed to omit tokens, subscription URLs and raw log contents.

These controls describe the implementation and automated coverage. They do not prove that every Windows installation or network behaves as intended.

## Known limitations

- **No real-hardware acceptance evidence.** Windows 10/11 traffic, DNS, IPv4/IPv6 egress, Wi-Fi/Ethernet handover, sleep/resume, crash recovery, uninstall cleanup, 100 reconnect cycles and a 24-hour soak still need to be recorded on clean test machines.
- **DNS and IPv6 leak protection is not independently proven.** Source checks and CI tests are not a substitute for packet captures and independent resolver tests on real networks.
- **The installer is not Authenticode-signed.** SmartScreen may warn and Windows cannot establish a trusted publisher identity from the package. Do not bypass Windows security controls to install it.
- **The service requires elevation during installation or repair.** The desktop UI is designed to run unelevated after the service is installed. This still requires clean-machine install, upgrade, rollback and uninstall acceptance.
- **Account and payment flows need end-to-end acceptance.** Email/Telegram/Google sign-in, trial eligibility, device limits, renewals, payment confirmation and account switching must be tested against the intended backend and providers.
- **No zero-logs or total-anonymity guarantee is made.** Server-side logging, hosting-provider visibility and the effects of intentional split routing or Russian bypass are outside what the desktop client can guarantee.

## Release policy

Until all P0 items in [the production release gate](docs/PRODUCTION_RELEASE_GATE.md) have evidence, GitHub builds must remain draft prereleases. A successful build, unit test, WFP self-test or checksum does not clear the production gate.

## Invariants

- TLS certificate verification remains enabled; production API calls use HTTPS.
- No production secret, signing key or private certificate is committed.
- User-facing errors do not expose raw logs, hosts, UUIDs, tokens or subscription paths.
- Failed route or DNS cleanup must be reported as a recovery failure, never as a successful disconnect.
