import test from 'node:test';
import { readServiceSource } from './helpers/service-source.mjs';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const native = readServiceSource();
const main = read('src-tauri/src/main.rs');
const job = read('service/src/tunnel/process.rs');
const engine = read('service/src/tunnel/engine.rs');
const cargo = read('src-tauri/Cargo.toml');
const ci = read('.github/workflows/ci.yml');
const transport = read('src-tauri/src/api_transport.rs');
const frontend = read('ui/app.js');

test('the VPN core is owned by a kill-on-close Job Object in the service', () => {
  assert.match(job, /JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE/);
  assert.match(job, /AssignProcessToJobObject/);
  assert.match(job, /impl Drop for ManagedChild/);
  assert.match(job, /a_supervised_child_is_terminated_when_dropped/);
  assert.match(engine, /ManagedChild::spawn\(/);
  assert.match(read('service/Cargo.toml'), /Win32_System_JobObjects/);
  // The desktop client has no process supervision of its own any more.
  assert.doesNotMatch(main, /mod windows_job;/);
  assert.match(main, /mod vpn_engine;/);
});

test('VPN session is revoked on all post-creation start failures', () => {
  assert.match(native, /let connection_result: Result<TunnelMetrics, String> = async \{/);
  assert.match(native, /if connection_result\.is_err\(\) \{/);
  // The engine owns its configuration; the app owns only the server session,
  // which it revokes on every failure after creating it.
  assert.doesNotMatch(native, /active_tunnel\.json/);
  assert.match(native, /Method::DELETE,\s*"\/vpn\/session"/);
});

test('the service keeps its configuration out of reach and cleans it on stop', () => {
  assert.match(engine, /fn write_private_json/);
  assert.match(engine, /let _ = std::fs::remove_file\(self\.config_path\(\)\)/);
  assert.match(engine, /let _ = std::fs::remove_file\(self\.preflight_path\(\)\)/);
  assert.match(read('service/src/tunnel/install.rs'), /remove_engine/);
});

test('VPN watchdog tolerates one missed probe, fails closed on proven leak, and never reconnects by itself', () => {
  assert.match(native, /let mut revoke_session = false;/);
  assert.match(native, /should_restart_after_health_probe\(/);
  assert.match(native, /proof == TunnelProof::RoutingBypass/);
  // Three definite misses in a row, so a slow probe never reconnects a live
  // tunnel by itself.
  assert.match(native, /const HEALTH_FAILURES_BEFORE_RESTART: u8 = 3;/);
  // A slow or inconclusive probe no longer restarts a live tunnel; only a
  // proven routing bypass does, so the threshold is never reached here.
  assert.match(native, /if restart \{/);
  assert.match(native, /crate::vpn_engine::stop\(\).await/);
  assert.match(native, /revoke_session = true;/);
  assert.match(native, /if revoke_session \{/);
  assert.match(main, /vpn_status\(\s*watchdog\.clone\(\),\s*watchdog\.state/);
  // The desktop watchdog only updates the tray and the network hint; the VPN
  // starts and stops only when the user clicks.
  const watchdogLoop = (main.split('let watchdog = app.handle().clone();')[1] || '').split('Ok(())')[0];
  assert.doesNotMatch(watchdogLoop, /vpn_start|vpn_stop|auto_reconnect/);
  assert.doesNotMatch(main, /auto_reconnect_if_due/);
  assert.doesNotMatch(native, /ReconnectState/);
  assert.match(watchdogLoop, /interval\(std::time::Duration::from_secs\(5\)\)/);
});

test('catalogue latency is a median of several handshakes, never the minimum', () => {
  const latency = read('src-tauri/src/latency.rs');
  const latencyCache = read('src-tauri/src/latency_cache.rs');
  // One discarded warm-up, several timed samples, median reported.
  assert.match(latency, /const SAMPLES: usize = 3;/);
  assert.match(latency, /pub fn summarize\(samples: &\[u32\]\) -> Option<\(u32, u32, u32\)>/);
  assert.match(latency, /median/);
  assert.match(latency, /loss_percent/);
  assert.match(latency, /pub struct Latency/);
  // The service uses it for every row and labels what the number is.
  assert.match(native, /crate::latency::probe\(/);
  assert.match(native, /"ping_method": "tcp_rtt"/);
  assert.match(latencyCache, /rtt_min_ms/);
  assert.match(latencyCache, /rtt_max_ms/);
  assert.match(latencyCache, /rtt_loss_percent/);
  // The old "take the smaller of two handshakes" shortcut is gone: a lucky
  // number must not be presented as the server distance.
  assert.doesNotMatch(native, /RTT_RECHECK_ABOVE_MS/);
  assert.doesNotMatch(native, /fn race_handshakes/);
  assert.doesNotMatch(native, /map_or\(first, \|second\| second\.min\(first\)\)/);
  // One slot per row, and the catalogue never waits longer than the probes.
  assert.match(native, /Semaphore::new\(rtt_targets\.len\(\)\.min\(32\)\)/);
  assert.match(native, /JoinSet::new\(\)/);
  assert.match(latencyCache, /server\["rtt_ms"\] = json!\(latency\.median\)/);
  assert.match(native, /timeout\(rtt_budget \+ Duration::from_millis\(250\), collect\)/);
  // A live tunnel skips the direct probe: connect() there is answered locally,
  // which would read as a one-millisecond server.
  assert.match(native, /if supported && valid_endpoint && active_tunnel\.is_none\(\) \{/);
  // The connect path reports the same median of the endpoint round trip.
  assert.match(
    native,
    /crate::latency::probe\(&latency_host, endpoint_port, Duration::from_millis\(900\)\)/,
  );
  assert.ok(
    native.indexOf('let latency_task') <
      native.indexOf('crate::vpn_engine::start(spec)'),
  );
});

test('preview and tagged releases stay unpublished until the production gate passes', () => {
  assert.match(ci, /preview-release:/);
  assert.match(ci, /draft: true/);
  const release = read('.github/workflows/release.yml');
  assert.match(release, /draft: true/);
  assert.match(release, /prerelease: true/);
  assert.match(release, /make_latest: false/);
});

test('the installer and draft release wait for Windows service, IPC and WFP integration', () => {
  assert.match(ci, /package-windows:[\s\S]*?needs: \[frontend, test, service\]/);
  assert.match(ci, /preview-release:[\s\S]*?needs: \[package-windows\]/);
});

test('Authenticode signing is enabled only with a complete certificate pair', () => {
  const release = read('.github/workflows/release.yml');
  assert.match(release, /name: Check Authenticode signing configuration[\s\S]*?id: signing/);
  assert.match(release, /steps\.signing\.outputs\.enabled == 'true'/);
  assert.match(release, /hasCertificate -ne \$hasPassword/);
  assert.match(release, /WINDOWS_CERTIFICATE_BASE64: \$\{\{ secrets\.WINDOWS_CERTIFICATE_BASE64 \}\}/);
});

test('release workflow signs GUI/service before embedding and signs installer after embedding', () => {
  const release = read('.github/workflows/release.yml');
  const signer = read('scripts/sign-binaries.ps1');
  const smoke = read('scripts/smoke-setup.ps1');
  const template = release.indexOf('name: Build installer template and standalone uninstaller');
  const payload = release.indexOf('name: Sign GUI, service and standalone uninstaller payload');
  const build = release.indexOf('name: Build the ByMeVPN installer with signed payload');
  const installer = release.indexOf('name: Sign the final payload-appended installer');
  const verify = release.indexOf('name: Install, verify runtime hashes, service, record and uninstall');
  const packageStep = release.indexOf('name: Package .exe installer, checksums and update manifest');
  assert.ok(template >= 0 && payload > template && build > payload && installer > build && verify > installer && packageStep > verify);
  assert.match(release, /run: \.\/scripts\/sign-binaries\.ps1 -Phase Payload/);
  assert.match(release, /run: \.\/scripts\/sign-binaries\.ps1 -Phase Installer/);
  assert.match(signer, /Get-AuthenticodeSignature/);
  assert.match(smoke, /BYMEVPN_EXPECT_AUTHENTICODE_SIGNED/);
  assert.match(signer, /\$targets = @\(\$gui, \$serviceExe, \$uninstallerExe\)/);
  assert.match(smoke, /\$signatureTargets = @\(\$installer, \$app, \$service, \$uninstaller\)/);
});
test('first stable release bootstrap skips only missing baselines and records the skip', () => {
  const release = read('.github/workflows/release.yml');
  const upgrade = read('scripts/update-upgrade-smoke.ps1');
  assert.match(release, /Detect previous published stable release/);
  assert.match(release, /steps\.previous-stable\.outputs\.available == 'true'/);
  assert.match(release, /Record first-release update bootstrap/);
  assert.match(release, /No previous public stable release exists/);
  assert.doesNotMatch(release, /BYMEVPN_BASELINE_VERSION: v0\.0\.1/);
  assert.match(upgrade, /releases\/latest/);
  assert.match(upgrade, /statusCode -eq 404/);
  assert.match(upgrade, /verified = \$false/);
  assert.match(upgrade, /skipped = \$true/);
  assert.match(upgrade, /baselineParsed -ge \$candidateParsed/);
});

test('Telegram login ticket is never sent in a URL on server errors', () => {
  const check = native.split('pub async fn telegram_check_session(')[1]
    .split('#[tauri::command]')[0];
  assert.match(check, /Method::POST,\s*"\/auth\/telegram\/check-session"/);
  assert.doesNotMatch(check, /check-session\?token=/);
});

test('account deletion requires explicit backend confirmation and clears only the same session', () => {
  assert.match(transport, /path == "\/me" && method == Method::DELETE/);
  assert.match(transport, /X-Confirm-Account-Deletion", "DELETE"/);
  const deletion = native.split('pub async fn auth_delete_account(')[1]
    .split('#[tauri::command]')[0];
  assert.match(deletion, /stop_tunnel_and_restore_network\(&state\)\.await\?/);
  assert.match(deletion, /request_in_session\([\s\S]*Some\(generation\)/);
  assert.match(deletion, /require_same_session\(generation, AUTH_GENERATION\.load/);
  assert.match(deletion, /clear_secrets\(\)/);
});

test('device deletion pins the request to the confirmed native session generation', () => {
  assert.match(native, /pub async fn delete_device\([\s\S]*?generation: u64/);
  const deleteDevice = native.split('pub async fn delete_device(')[1].split('#[tauri::command]')[0];
  assert.match(deleteDevice, /request_in_session\([\s\S]*?Some\(generation\)/);
  assert.match(frontend, /invoke\('delete_device', \{ deviceId, generation \}\)/);
  assert.match(frontend, /if \(!sameAccount\(\) \|\| state\.deviceRemovalBusy\) return;/);
});

test('catalogue latency is painted from the catalogue response itself', () => {
  // The old event subscription arrived after the rows were rendered, so the
  // server list stayed on "not tested"; the round trip now travels with the
  // JSON and renders synchronously.
  assert.doesNotMatch(frontend, /setupServerLatencyListener/);
  assert.doesNotMatch(frontend, /server-latency-update/);
  const latencyPresentation = read('ui/features/servers/latency-presentation.js');
  assert.match(latencyPresentation, /const rtt = Number\(server\?\.rtt_ms\) \|\| 0;/);
  assert.match(frontend, /serverLatencyPresentation/);
});

test('a repeat connect skips the second core start instead of paying for it twice', () => {
  // The TUN-free probe starts a whole copy of the core. A server that passed
  // that check a moment ago is not measured again, which removes the largest
  // single cost of a connection.
  assert.match(engine, /fn spec_fingerprint\(spec: &TunnelSpec\) -> String/);
  assert.match(engine, /const PROBE_TRUST: Duration = Duration::from_secs\(3600\);/);
  assert.match(engine, /const ENGINE_VERIFY_TTL: Duration = Duration::from_secs\(600\);/);
  assert.match(engine, /fn ensure_engine\(&self\) -> Result<\(\), Failure>/);
  assert.match(engine, /if let Some\(report\) = self\.trusted_probe\(&fingerprint\)/);
  assert.match(engine, /self\.remember_probe\(&fingerprint\)/);
  // A start that failed must be measured again, never trusted.
  assert.match(engine, /self\.forget_probe\(\);/);
  // Readiness is polled far more often than the old 80 ms tick, so the tunnel
  // is reported as soon as Windows actually selects it.
  assert.match(engine, /const ADAPTER_POLL: Duration = Duration::from_millis\(10\);/);
  assert.match(engine, /const ROUTE_POLL: Duration = Duration::from_millis\(12\);/);
  // The subscription check and the session request no longer run one after
  // the other.
  assert.match(native, /let subscription_task = \{/);
  assert.match(native, /subscription_task\s*\.await/);
});

test('a repairing service or a busy pipe never reads as a lost tunnel', () => {
  // Windows readiness is polled far more often than the old 80 ms tick.
  assert.match(native, /const TUNNEL_REPAIR_GRACE: Duration = Duration::from_secs\(20\);/);
  assert.match(native, /"repairing" \| "starting" \| "verifying" \| "probing"/);
  assert.match(native, /unconnected_since/);
  // One status read, and a failed read keeps the tunnel instead of revoking
  // the server session.
  assert.match(native, /let engine = crate::vpn_engine::status\(\)\s*\.await\s*\.ok\(\)/);
  assert.doesNotMatch(native, /let engine_running = crate::vpn_engine::status\(\)/);
  // A busy pipe is waited for, not treated as a stopped service.
  const pipe = read('service/src/ipc/pipe.rs');
  assert.match(pipe, /const ERROR_PIPE_BUSY: u32 = 231;/);
  assert.match(pipe, /error == ERROR_PIPE_BUSY && Instant::now\(\) < deadline/);
  assert.match(pipe, /pub const CONNECT_WAIT: Duration = Duration::from_millis\(1500\);/);
});
