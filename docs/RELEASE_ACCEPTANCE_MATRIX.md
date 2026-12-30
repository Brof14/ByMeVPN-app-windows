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
| `UPDATE.json` is UTF-8, BOM-free, valid JSON, notes contain no `?`, version/URL/size/SHA-256 match the installer | `scripts/verify-update-manifest.ps1` (CI `package-windows`, release) |

## 1a. Privileged service and kill switch (AUTO)

| Check | Evidence |
| --- | --- |
| Protocol framing, limits, replay guard, argument validation, state machine, filter plan | `cargo test --manifest-path service/Cargo.toml` (CI job `service`) |
| Real WFP engine: transaction, sublayer, filter install, enumeration match, loopback target blocked for IPv4 and IPv6, reachable again after removal, foreign filter count unchanged, `own=0` after removal | `ByMeVPNService.exe --wfp-selftest` |
| Service install/start and authenticated pipe; endpoint set; Kill Switch arm request refused without a live tunnel; disarm remains idempotent | `--install`, `--status`, `--ipc-selftest` |
| A different executable is refused | copied binary outside the pinned path, then `--status` must fail |
| Uninstall removes registration and our filters | `--uninstall`, `--filters` (`own=0`) |

These run on a hosted Windows runner, so they prove the WFP filter mechanism and
that IPC refuses unsafe enablement without a live tunnel. They do **not** prove
that a live user tunnel arms, survives a real network drop or releases filters
safely on every machine. Those scenarios are explicit hardware gates below and
are **not yet executed**.

## 2. Network correctness (HW)

| Scenario | Pass condition |
| --- | --- |
| Each supported protocol, Wi-Fi and Ethernet | Adapter `ByMeVPN` up; IPv4 and IPv6 default routes via TUN; public egress differs from the pre-VPN address. |
| IPv6 present on the physical link | TUN owns `::/0`, or the UI reports that IPv6 may bypass the VPN and the session is not "verified". |
| IPv6 absent | No leak possible; the app says so explicitly. |
| DNS, connected | Queries to independent resolvers show the tunnel resolver; UDP and TCP where applicable. |
| DNS during connect, failover and after disconnect | No query leaves through the physical path. |
| Kill Xray, WebView, helper | No orphan process; routes/DNS restored; UI reports disconnection. |
| Live Kill Switch with a real backend tunnel | Preference-on start arms and verifies WFP before route changes; enable/disable while connected; force tunnel drop; confirm WFP stays fail-closed until ordered network restoration; reboot and uninstall leave no owned filters. |
| Sleep / resume, network handover | Reconnect within the bounded backoff; fresh proof, not a stale one, including when the UI is hidden in the tray. |
| 100 connect/disconnect/switch cycles | No growing process/thread/handle count; no route left behind. |
| 24-hour soak | Stable memory, CPU and tunnel; reconnect after induced drops. |

## 3. Account, entitlement and payments (EXT)

| Scenario | Pass condition |
| --- | --- |
| Email, Telegram, Google sign-in (success and abort) | Correct account; no token in WebView/logs. |
| Introductory offer | One-time 7-day offer for 10 RUB, two-device limit and explicit auto-renewal consent; payment is confirmed against its own invoice. |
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

- Frontend source/behaviour contracts: 269 tests (latest measured Node test-runner total; the current PR run must remain green).
- Service crate: protocol, state machine, filter plan and path-pinning tests
  plus the WFP/IPC integration job described above.
- Rust unit tests: configuration generation, routing classification, update
  parsing, process supervision, log sanitization.
- Bundled Xray accepts synthetic configurations via `xray run -test`
  (config validity only, not live traffic).

Rows marked **HW** and **EXT** are the remaining gaps between the current
preview and a production release.
