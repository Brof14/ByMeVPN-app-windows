# ByMeVPN for Windows

Windows desktop client for ByMeVPN, built with Tauri 2, Rust and a small HTML/CSS/JavaScript frontend.

## Release status

**Current source version: 1.2.53.**

This repository is in experimental preview. Passing CI confirms that selected source contracts, Rust tests, service tests and installer checks pass; it does not prove that the VPN is leak-free or production-ready on a user's Windows device. There is no approved stable release.

Preview installers are published as GitHub **draft prereleases**. Do not treat them as certified privacy software or use them as the sole protection for sensitive activity.

## Architecture

- The desktop UI runs as a standard Windows user.
- The separately installed `ByMeVPNService.exe` owns privileged tunnel operations, Wintun/Xray lifecycle, system routing and the Windows Filtering Platform policy.
- The UI communicates with the service through a typed, authenticated local pipe. The UI cannot submit arbitrary executable paths, shell commands or raw routing rules.
- Xray and Wintun runtime files are pinned by SHA-256 and checked before use.
- Account credentials are stored through Windows Credential Manager.
- The interface is RU/EN and follows the Android client where behavior is shared, with desktop-specific navigation and controls.

These are source-level and CI-verified properties. Real Windows network behavior still needs hardware acceptance.

## Download and verify

Open [GitHub Releases](https://github.com/Brof14/ByMeVPN-app-windows/releases). The newest preview may be a draft and may not be visible to users without repository access until it is reviewed and published.

For each installer:
1. Download the `.exe` and the matching `SHA256SUMS.txt` from the same release.
2. Verify the checksum before running the installer.
3. Do not disable SmartScreen, Defender, UAC or other Windows security controls to install an unsigned build.

The installer may request elevation once to install or update the privileged Windows service. The desktop UI itself should not request administrator privileges at every launch.

## Verification

The CI workflows cover the checks that can be automated:

- Frontend syntax and regression tests: `node --check ui/app.js` and `node --test tests/*.test.mjs`.
- Rust formatting, compilation and unit tests.
- Windows service IPC, WFP policy and runtime-integrity tests.
- NSIS package build, install/uninstall smoke test and checksum generation.
- Structural lint with `deslop-please` for the Tauri Rust code, Windows service and UI JavaScript.

The remaining production gates include real Windows 10/11 tests for each supported protocol, DNS and IPv4/IPv6 behavior, network changes, sleep/resume, crash recovery, clean-machine installation and rollback, Authenticode signing, and end-to-end account/payment acceptance.

See:
- [Production release gate](docs/PRODUCTION_RELEASE_GATE.md)
- [Release acceptance matrix](docs/RELEASE_ACCEPTANCE_MATRIX.md)
- [Security policy and threat model](SECURITY.md)
- [Architecture](docs/ARCHITECTURE.md)
- [Current status](docs/STATUS.md)

## Development

Requirements: Windows 10/11 x64, Rust stable, Microsoft C++ build tools and WebView2 Runtime.

The frontend lives in `ui/`, the Tauri application in `src-tauri/`, and the privileged Windows service in `service/`. Runtime assets and packaging scripts are under `vendor/` and `scripts/`.

Do not commit passwords, tokens, subscription URLs, VPN keys, signing certificates or other secrets. TLS certificate verification must remain enabled.
