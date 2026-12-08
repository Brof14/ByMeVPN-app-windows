# Windows service, IPC and kernel kill switch

This document describes what the privileged part of ByMeVPN actually does, how
the desktop client reaches it, and which checks have run.

## 1. Split

| Component | Runs as | Responsibility |
| --- | --- | --- |
| Desktop client (`ByMeVPN.exe`) | The signed-in user (still elevated in 1.2.42, see §7) | Account, subscription, UI, Xray launch and tunnel orchestration. |
| `ByMeVPNService.exe` | `LocalSystem`, auto-start | Kernel kill switch, endpoint allowlist, network recovery for the ByMeVPN adapter. |

The service listens on one local named pipe. It never opens a TCP port, never
starts a client-supplied program, and has no command that accepts a path, an
executable, a command line or a script.

## 2. IPC

* Pipe name: `\\.\pipe\bymevpn-service-v1`.
* DACL: `D:(A;;GA;;;SY)(A;;GA;;;IU)` — SYSTEM and interactive users only.
* `PIPE_REJECT_REMOTE_CLIENTS` refuses any SMB/remote attempt.
* One instance per connection, four in total, each with a five-second
  read/write deadline implemented with overlapped I/O and `CancelIoEx`, so a
  stalled client cannot hold a worker.
* Handshake: `ClientHello` (32-byte nonce) → `ServerHello` (session bound to the
  nonce and the service process). Every request carries the session and a
  strictly increasing sequence number; a repeat or a reordering is refused and
  closes the connection. This is the replay guard.
* Frames are a 4-byte little-endian length plus JSON, capped at 16 KiB before
  allocation. Unknown fields and unknown command tags are rejected.
* Protocol version is `1`; a different version is refused rather than guessed.

Commands (the complete list): `Ping`, `Status`, `KillSwitchSet { enabled }`,
`KillSwitchReconcile`, `EndpointSet { host, port }`, `EndpointClear`,
`NetworkRecover`.

`EndpointSet` accepts an IP literal or a plain ASCII DNS name plus a port.
Slash, backslash, colon, quotes, shell metacharacters, `..`, whitespace,
leading hyphens, single-label names and non-ASCII names are rejected, so the
field cannot smuggle a path or a command. The service resolves the name itself
and keeps at most eight addresses.

### Caller authentication

Three checks must pass before one command is answered:

1. the pipe DACL admitted the token;
2. `GetNamedPipeClientProcessId` → `OpenProcess` →
   `QueryFullProcessImageNameW` produced an image path equal to the installed
   client path pinned at install time
   (`HKLM`-protected `%ProgramData%\ByMeVPN\service-policy.json`), and
   `GetTokenInformation(TokenUser)` is a real user SID or SYSTEM — anonymous
   and nobody are refused;
3. the request passed framing, version, session and replay checks.

The path comparison removes `\\?\`, normalises separators and case. Program
Files is writable only by administrators, so an unprivileged process cannot
swap the pinned client for its own binary.

## 3. Kill switch

WFP objects use fixed project GUIDs:

* provider `{a7c4e6b0-3d2a-4f6b-9e81-5b8c2d1f4a70}`
* sublayer `{a7c4e6b0-3d2a-4f6b-9e81-5b8c2d1f4a71}`

Behaviour:

* the engine is opened **without** `FWPM_SESSION_FLAG_DYNAMIC`, so filters are
  persistent kernel objects and keep blocking while the service is down;
* every filter carries the provider key; removal enumerates that key only, so
  no other provider, no Windows Firewall rule and no system policy is touched;
* installation runs in one transaction: our old filters are deleted and the new
  plan added atomically, then the engine is enumerated again and the key set
  compared with the plan. `Active` is reachable only after that comparison;
* the transport endpoint and TCP-level endpoint stay reachable by address so the
  tunnel can be established;
* loopback, DHCP and the tunnel interface are permitted; everything else on the
  physical path is blocked, for IPv4 and IPv6 independently;
* DNS to any resolver outside the tunnel is blocked explicitly, so a resolver
  configured on the physical adapter cannot answer.

States: `disabled → arming → active → recovering → disabled`, plus `failed` and
`recovery_required`. `Arming`, `Recovering`, `Failed` and `RecoveryRequired`
keep blocking (fail closed) but never claim protection. Only `Active` says
"protection verified".

On service start, the remembered endpoint and the user's choice are read from
`%ProgramData%\ByMeVPN\service-state.json`. Leftover filters are rebuilt around
that endpoint and verified, or removed when protection was not requested — the
service never assumes an unknown filter set is protection.

Not implemented by design in 1.2.42: inbound blocking. The kill switch stops
egress leaks (the VPN threat model); blocking inbound on the physical adapter
is a firewall feature and would risk breaking legitimate replies.

## 4. Installer lifecycle

`src-tauri/windows/installer-hooks.nsh`:

* `PREINSTALL`: end the tray client, stop the earlier service and wait until
  its binary can be replaced. The registration itself is kept: deleting it
  first left the new install racing a service that Windows still reported as
  "marked for deletion", and a failed re-registration left the app with no
  protection service at all.
* `POSTINSTALL`: `ByMeVPNService.exe --install --client "$INSTDIR\ByMeVPN.exe"`,
  retried up to four times, then `sc start` (also retried), then `sc query`. A
  failure is written to the install log and the app still installs; the UI then
  reports that the protection service is unavailable rather than pretending
  protection exists.
* `PREUNINSTALL`: `--uninstall`, which removes our WFP filters *before*
  deleting the service, so an uninstall cannot leave the machine offline.
* `POSTUNINSTALL`: confirms the registration is gone.

Service recovery actions: restart after 5 s, 15 s and 60 s, reset period one
day.

## 5. Automated coverage

Executed in this repository's CI (`.github/workflows/ci.yml`, job `service`):

| Check | What it proves |
| --- | --- |
| `cargo test` on the service crate | Protocol framing and limits, replay guard, argument validation, state-machine transitions, filter-plan content and key stability, path comparison. |
| `ByMeVPNService.exe --wfp-selftest` | Real WFP engine: transaction open, sublayer creation, filter installation, enumeration match, a loopback listener is reachable, then the same connection is refused while our filter is installed, then reachable again after removal, for IPv4 and IPv6 separately, removal leaves `own=0` and the foreign filter count unchanged. |
| `--install`, `--status`, `--ipc-selftest` | Service registration, start, authenticated pipe, endpoint set, arm → `active` with verified filters, disarm → `disabled`. |
| Untrusted client from another path | The service refuses a process whose image is not the pinned client. |
| `--uninstall`, `--filters` | Service removed, own filters gone. |

Locally in this change: the service crate's platform-neutral tests run on the
build host, and `cargo check --all-targets --target x86_64-pc-windows-msvc`
compiles the Windows code. Linux cannot run WFP, so nothing above is claimed as
executed until the CI job reports.

## 6. Physical acceptance checklist

Needs a real Windows 10/11 machine in a controlled network. Record expected
state, observed state, verdict and an artifact (screenshot, `Get-NetRoute`,
`pktmon`, browser egress page) per row.

| # | Scenario | Pass condition |
| --- | --- | --- |
| 1 | IPv4-only link | Only endpoint and tunnel traffic connects; other IPv4 connections fail while armed with the tunnel down. |
| 2 | IPv6-only link | Same for IPv6; no `2001:`/`2a00:` egress outside the tunnel. |
| 3 | Dual stack | Both families blocked outside the tunnel. |
| 4 | Wi-Fi, then Ethernet | Plan rebuilds on the new LUID; no stale interface exception. |
| 5 | DHCP renewal | Lease renews while armed; no other UDP 67/68 traffic. |
| 6 | DNS server change on the physical adapter | Queries still fail outside the tunnel; `nslookup` to the new resolver times out. |
| 7 | Wi-Fi ↔ Ethernet handover | Recovering → Active within a few seconds; egress matches the VPN. |
| 8 | Disconnect/reconnect the cable | Same as 7. |
| 9 | Sleep/resume | Filters still present and verified after wake. |
| 10 | Xray crash | Traffic blocked, UI shows protection active and VPN down; no plaintext egress. |
| 11 | GUI crash | Filters remain; the service still reports `active`; internet stays blocked until disconnect or disable. |
| 12 | Service restart | Leftover filters rebuilt around the remembered endpoint and verified; no unprotected window. |
| 13 | VPN endpoint change | Old endpoint exception removed, new one added, traffic follows. |
| 14 | Failover to another server | Same as 13. |
| 15 | Kill switch off | Internet works normally; `own=0` filters. |
| 16 | Reboot while armed | After boot the plan is restored and verified before reporting protection. |
| 17 | Uninstall while armed | Filters removed; internet works; service gone. |

Per scenario also check TCP, UDP, DNS over UDP/53 and DNS over TCP/53, and the
observed public IP.

## 7. Known limitations (1.2.43)

* Elevation is gone from the app: the manifest is `asInvoker` and the service
  owns the core process, the TUN adapter, routes, DNS and the kill switch. What
  is still unproven is behaviour on physical hardware; see §6 and
  `docs/RELEASE_ACCEPTANCE_MATRIX.md` for the run that has to happen before a
  leak-free claim is made.
* No Authenticode certificate is available in this repository, so the client,
  service and installer are unsigned. `scripts/sign-binaries.ps1` and the gated
  workflow step are ready for a real certificate; nothing is claimed as signed.
* The WFP integration test deliberately blocks only the documentation range, so
  the full block-all profile is verified on hardware, not on a shared CI runner.
* No physical Windows acceptance run has been recorded yet; the table in §6 is
  the script for it.
