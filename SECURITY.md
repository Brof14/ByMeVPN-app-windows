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
- A separate privileged Windows service (`ByMeVPNService.exe`, LocalSystem,
  auto-start) owns the kernel kill switch. The desktop client can only reach
  it through a local named pipe with a restrictive DACL, peer image-path
  pinning, SID checks, a strict frame limit, a session bound to a fresh nonce,
  a monotonic sequence number and a typed command set. There is no command that
  takes a path, an executable or a shell line.
- The kill switch is a real WFP policy under ByMeVPN-owned provider and
  sublayer GUIDs: persistent filters that survive a service crash, installed in
  one transaction, enumerated back and compared with the plan before the app may
  say protection is active. IPv4 and IPv6 are covered separately and DNS to a
  resolver outside the tunnel is blocked explicitly.

## Verified protection, not claimed protection

The client shows a kill-switch state taken from the service, never from a local
setting. `Active` is reachable only after the filter set was read back from the
kernel and matched the plan; `failed` and `recovery_required` keep blocking
while telling the user that protection is not confirmed. When the service is
not installed or refuses the client, the app says the protection service is
unavailable instead of implying protection exists. See
[docs/WINDOWS_SERVICE_AND_KILL_SWITCH.md](docs/WINDOWS_SERVICE_AND_KILL_SWITCH.md).

## What the client does not yet guarantee

- **The kernel kill switch is implemented but has no physical acceptance run
  yet.** Its filters are applied and verified by the privileged service, and a
  CI job exercises the real engine with a scoped policy. The complete
  block-all profile, sleep/resume, handover and reboot behaviour are scripted
  in the acceptance checklist and still have to be executed on hardware. The
  switch blocks egress; it deliberately does not block inbound connections.
- **No Authenticode signature.** Published installers are unsigned, so
  SmartScreen may warn and publisher identity is not cryptographically proven.
  SHA-256 from the same release is the only integrity check available.
- **Administrator privileges are still required at launch.** The privileged
  service and its authenticated IPC exist and own the kill switch, but tunnel
  creation (Wintun adapter, Xray process, route/DNS handoff) still runs in the
  client. Removing `requireAdministrator` before that path moves into the
  service would break connecting, so it stays elevated in 1.2.42. Do not remove
  the manifest requirement alone.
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
