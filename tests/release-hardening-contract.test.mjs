import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { readServiceSource } from './helpers/service-source.mjs';
import { readFrontendSource } from './helpers/frontend-source.mjs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const native = readServiceSource();
const main = read('src-tauri/src/main.rs');
const job = read('service/src/tunnel/process.rs');
const engine = read('service/src/tunnel/engine.rs');
const cargo = read('src-tauri/Cargo.toml');
const ci = read('.github/workflows/ci.yml');
const transport = read('src-tauri/src/api_transport.rs');
const frontend = readFrontendSource();

test('the VPN core is owned by a kill-on-close Job Object in the service', () => {
  assert.match(job, /JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE/);
  assert.match(job, /AssignProcessToJobObject/);
  assert.match(job, /impl Drop for ManagedChild/);
  assert.match(job, /a_supervised_child_is_terminated_when_dropped/);
  assert.match(engine, /ManagedChild::spawn\(/);
  assert.match(read('service/Cargo.toml'), /Win32_System_JobObjects/);
  // The desktop client has no process supervision of its own any more.
  assert.doesNotMatch(main, /mod windows_job;/);
  assert.match(main, /mod network;/);
  assert.match(main, /pub use network::\{[^}]*vpn_engine/);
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

test('VPN health checks fail closed only on a proven routing bypass', () => {
  assert.match(native, /should_restart_after_health_probe\(/);
  assert.match(native, /proof == TunnelProof::RoutingBypass/);
  assert.match(native, /terminal_proof = Some\("routing_bypass"\.to_string\(\)\)/);
  assert.doesNotMatch(native, /\*consecutive_failures >= 2/);
  assert.match(native, /Command::TunnelStop/);
  assert.match(native, /revoke_session = true;/);
  assert.match(main, /vpn_status\(\s*watchdog\.clone\(\),\s*watchdog\.state/);
  assert.match(main, /auto_reconnect_if_due\(watchdog\.clone\(\)\)/);
  assert.match(main, /interval\(std::time::Duration::from_secs\(2\)\)/);
});

test('temporary service IPC errors do not become disconnects or duplicate starts', () => {
  assert.match(native, /request\(bymevpn_service::protocol::Command::Status\)\s*\.await\?\s*\.ok_or_else/);
  assert.match(native, /pub fn tunnel_lifecycle_is_pending\(connected: bool, state: &str\)/);
  assert.match(native, /if tunnel_lifecycle_is_pending\(service_vpn\.vpn\.connected, &service_vpn\.vpn\.state\)/);
  assert.match(main, /let Ok\(metrics\) = status else \{\s*continue;/);
  assert.doesNotMatch(main, /let dropped = was_connected && !connected/);
  const dropHandler = frontend.slice(frontend.indexOf('function handleServerDrop'), frontend.indexOf('function startStatusPolling'));
  assert.doesNotMatch(dropHandler, /invoke\('vpn_stop'\)|toggleVpn\(/);
  assert.match(dropHandler, /proof === 'routing_bypass'/);
  assert.match(read('ui/index.html'), /id="auth-session-recovery"/);
  assert.match(frontend, /function isDefinitiveSessionExpiry/);
});

test('catalogue latency is a median of several handshakes, never the minimum', () => {
  const latency = read('src-tauri/src/network/latency.rs');
  // One discarded warm-up, several timed samples, median reported.
  assert.match(latency, /const SAMPLES: usize = 3;/);
  assert.match(latency, /pub fn summarize\(samples: &\[u32\]\) -> Option<\(u32, u32, u32\)>/);
  assert.match(latency, /median/);
  assert.match(latency, /loss_percent/);
  assert.match(latency, /pub struct Latency/);
  // The service uses it for every row and labels what the number is.
  assert.match(native, /crate::latency::probe\(/);
  assert.match(native, /"ping_method": "tcp_rtt"/);
  assert.match(native, /rtt_min_ms/);
  assert.match(native, /rtt_max_ms/);
  assert.match(native, /rtt_loss_percent/);
  // The old "take the smaller of two handshakes" shortcut is gone: a lucky
  // number must not be presented as the server distance.
  assert.doesNotMatch(native, /RTT_RECHECK_ABOVE_MS/);
  assert.doesNotMatch(native, /fn race_handshakes/);
  assert.doesNotMatch(native, /map_or\(first, \|second\| second\.min\(first\)\)/);
  // One slot per row, and the catalogue never waits longer than the probes.
  assert.match(native, /Semaphore::new\(rtt_targets\.len\(\)\.min\(32\)\)/);
  assert.match(native, /JoinSet::new\(\)/);
  assert.match(native, /server\["rtt_ms"\] = json!\(latency\.median\)/);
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
      native.indexOf('Command::TunnelStart { tunnel: spec }'),
  );
});

test('preview builds stay drafts while a tagged release is published', () => {
  assert.match(ci, /preview-release:/);
  assert.match(ci, /draft: true/);
  const release = read('.github/workflows/release.yml');
  assert.match(release, /draft: true/);
  assert.match(release, /prerelease: true/);
  assert.match(release, /make_latest: false/);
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
  assert.match(frontend, /const rtt = Number\(server\?\.rtt_ms\) \|\| 0;/);
  assert.match(frontend, /serverLatencyPresentation/);
});
