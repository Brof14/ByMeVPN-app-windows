# Security policy and threat model — ByMeVPN for Windows

**Status:** experimental preview. This document states what the client actually
does and does not guarantee. It is not a certification.

## Reporting a vulnerability

Email **support@bymevpn.space** with a description and, if possible, the app
version shown in *Support → About*. Do not open a public issue for a suspected
leak, credential exposure or privilege-escalation flaw. Never include tokens,
subscription URLs or account passwords in a report.

## What the client protects

- Account tokens are stored in Windows Credential Manager, never in the
  WebView, a JSON file, a command line or a log.
- Server configuration is generated natively from the API response. The
  WebView cannot submit a raw Xray config, an executable path, a route or a
  WFP rule.
- The bundled Xray and Wintun binaries are pinned by SHA-256 at build time and
  re-verified before every launch. A modified runtime refuses to start.
- Xray runs under a kill-on-close Windows Job Object, so a crashed UI cannot
  leave an orphaned VPN process.
- Every connect attempt is verified against an authenticated loopback proxy
  and the normal TUN path. Xray merely running is never treated as
  "connected".
- A detected routing bypass rolls the tunnel back. An unproven traffic check
  keeps the tunnel but shows it as unverified, rather than replacing it with a
  false error.
- IPv6 is now measured separately. If Windows has a usable IPv6 address on the
  physical link while the tunnel has no `::/0` route, the app reports that
  IPv6 may bypass the VPN and does not mark the session verified.
- Update downloads are accepted only from GitHub HTTPS hosts and must match
  the SHA-256 published in the same release.

## What the client does not yet guarantee

- **No kernel-level Kill Switch.** Protection during a sudden tunnel loss is
  application-owned route/DNS cleanup. Xray installs its own `misconfigtun`
  leak block, but ByMeVPN does not yet own a verified WFP policy that fails
  closed.
- **No Authenticode signature.** Published installers are unsigned, so
  SmartScreen may warn and publisher identity is not cryptographically proven.
  SHA-256 from the same release is the only integrity check available.
- **Administrator privileges are required at launch.** A least-privilege UI
  with a signed privileged VPN service and authenticated IPC is not
  implemented. Do not remove the manifest requirement alone: route setup
  depends on it.
- **DNS leak freedom is not proven.** The TUN config requests DNS leak
  blocking and the app checks that a public name resolves while connected, but
  a resolved name is not proof of the resolver that answered.
- **Live Windows acceptance is incomplete.** Real Windows 10/11 traffic,
  IPv4/IPv6 egress, network handover, sleep/resume and 100-cycle soak runs
  still need to be performed on hardware. See
  [RELEASE_ACCEPTANCE_MATRIX.md](docs/RELEASE_ACCEPTANCE_MATRIX.md).

## Invariants the code must keep

- TLS certificate verification is never disabled and the API is HTTPS-only.
- No hardcoded production secret, signing key or certificate is committed.
- User-facing text never contains raw log lines, hosts, UUIDs, tokens or
  subscription paths.
- A failed cleanup is reported as `network_recovery_required` instead of
  claiming the network was restored.
