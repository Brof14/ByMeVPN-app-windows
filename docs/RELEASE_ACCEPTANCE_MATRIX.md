# Release acceptance matrix — ByMeVPN for Windows

Use this matrix before any public (non-preview) release. Each row needs an
artifact: a log, a screenshot, a packet capture or a signed checklist entry.
A green CI run does not satisfy any row.

Legend: **AUTO** = covered by an automated check in this repository;
**HW** = requires real Windows hardware/VM; **EXT** = depends on backend or
certificate infrastructure outside this repository.

## 1. Build and packaging (AUTO)

| Check | Evidence |
| --- | --- |
| `node --test tests/*.test.mjs` | CI frontend job |
| `cargo fmt --check`, `cargo check`, `cargo test --release` | CI Windows job |
| Tauri NSIS build | CI `package-windows` job |
| Install → runtime hash check → uninstall | `scripts/smoke-nsis.ps1` |
| `SHA256SUMS.txt` matches the installer | `scripts/package-installers.ps1` |

## 2. Network correctness (HW)

| Scenario | Pass condition |
| --- | --- |
| Each supported protocol, Wi-Fi and Ethernet | Adapter `ByMeVPN` up; IPv4 and IPv6 default routes via TUN; public egress differs from the pre-VPN address. |
| IPv6 present on the physical link | TUN owns `::/0`, or the UI reports that IPv6 may bypass the VPN and the session is not "verified". |
| IPv6 absent | No leak possible; the app says so explicitly. |
| DNS, connected | Queries to independent resolvers show the tunnel resolver; UDP and TCP where applicable. |
| DNS during connect, failover and after disconnect | No query leaves through the physical path. |
| Kill Xray, WebView, helper | No orphan process; routes/DNS restored; UI reports disconnection. |
| Sleep / resume, network handover | Reconnect within the bounded backoff; fresh proof, not a stale one. |
| 100 connect/disconnect/switch cycles | No growing process/thread/handle count; no route left behind. |
| 24-hour soak | Stable memory, CPU and tunnel; reconnect after induced drops. |

## 3. Account, entitlement and payments (EXT)

| Scenario | Pass condition |
| --- | --- |
| Email, Telegram, Google sign-in (success and abort) | Correct account; no token in WebView/logs. |
| Trial activation | One-time 3-day provisioning confirmed by the backend. |
| Plans 2/5/10 devices | Prices and device limits match the server catalog. |
| YooKassa checkout, cancel, webhook, refund | No entitlement without provider confirmation. |
| Logout, account switch, account deletion | Session revoked; no credential leaks to another Windows user. |

## 4. Distribution (EXT)

| Requirement | Status |
| --- | --- |
| Microsoft Authenticode signature | **Blocked** — no certificate configured. |
| Clean-machine install/rollback without disabling SmartScreen/UAC/Defender | Required. |
| Staged rollout and rollback path | Required. |
| Named release-owner approval with evidence | Required. |

## 5. Current automated coverage

- Frontend source/behaviour contracts: 169+ tests (grows with each fix).
- Rust unit tests: configuration generation, routing classification, update
  parsing, process supervision, log sanitization.
- Bundled Xray accepts synthetic configurations via `xray run -test`
  (config validity only, not live traffic).

Rows marked **HW** and **EXT** are the remaining gaps between the current
preview and a production release.
