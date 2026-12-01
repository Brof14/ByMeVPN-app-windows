import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const get = p => readFileSync(new URL('../' + p, import.meta.url), 'utf8');
const service = get('src-tauri/src/service.rs');
const tunConfig = get('src-tauri/src/tun_config.rs');
const tunHealth = get('src-tauri/src/tun_health.rs');
const egress = get('src-tauri/src/egress.rs');

test('selected VPN endpoint must respond before Xray takes over Windows TUN', () => {
  const start = service.slice(service.indexOf('pub async fn vpn_start('), service.indexOf('pub async fn vpn_stop('));
  const preflight = start.indexOf('preflight_xray_server(');
  const tunLaunch = start.indexOf('.arg(&config_path)', preflight);
  assert.ok(preflight > 0 && tunLaunch > preflight, 'preflight must finish before full tunnel starts');
  assert.match(start, /preflight_attestation_config\(&xray_config\)/);
  assert.match(start, /if !preflight_server_reachable \{/);
  // The listener wait is a startup guard, not a second connect budget.
  assert.match(start, /wait_for_probe_listener\(probe_port, Duration::from_millis\(600\)\)/);
  assert.match(start, /xray_failure_diagnosis/);
  assert.match(start, /preflight_child\.kill\(\)/);
  assert.match(start, /preflight_child\.wait\(\)/);
  assert.match(tunConfig, /fn preflight_attestation_config\(/);
  assert.match(tunConfig, /"inbounds": \[probe\]/);
  assert.match(tunConfig, /"outboundTag": "proxy"/);
});

test('an unproven traffic check keeps a running tunnel instead of failing the connect', () => {
  const start = service.slice(service.indexOf('pub async fn vpn_start('), service.indexOf('pub async fn vpn_stop('));
  assert.match(start, /if !proof\.traffic_confirmed\(\) \{/);
  // A slow first HTTPS request over a fresh Wintun adapter is a warm-up, not a
  // dead server. Unconfirmed traffic leaves the session unverified and running;
  // the background health probe upgrades it.
  assert.doesNotMatch(start, /Не удалось подтвердить подключение/);
  assert.doesNotMatch(start, /Сервер отвечает слишком медленно/);
  // Only definite breakage rolls the tunnel back.
  assert.match(start, /if !matches!\(child\.try_wait\(\), Ok\(None\)\) \{/);
  assert.match(start, /if proof == TunnelProof::RoutingBypass \{/);
  assert.match(start, /if routes\.definitely_missing\(\) \{/);
  assert.match(start, /stop_failed_tun\(&mut child, &config_path\)\.await/);
  assert.ok(
    start.indexOf('if routes.definitely_missing() {') < start.indexOf('*lock = Some(ActiveTunnel {'),
  );
  // The Wintun adapter appears asynchronously, so the route verdict is polled
  // until Windows has applied it instead of being read once after launch.
  assert.match(start, /while routes\.definitely_missing\(\)/);
  assert.match(
    start,
    /let handoff_deadline = tokio::time::Instant::now\(\) \+ Duration::from_millis\(2200\)/,
  );
  assert.match(start, /let verified_ip = proof\.verified_ip\(\)/);
  // Nothing on the connect path may hold the button for four seconds or more.
  assert.doesNotMatch(start, /Duration::from_secs\((?:[4-9]|\d{2,})\)/);
  assert.match(egress, /TrafficObservedUnverified/);
  assert.match(egress, /BaselineUnavailable/);
  assert.match(start, /egress_verified: verified_ip\.is_some\(\)/);
  assert.match(service, /cleanup_bymevpn_routes_after_exit/);
  assert.match(tunHealth, /Remove-NetRoute/);
  assert.doesNotMatch(tunHealth, /Remove-NetRoute\s+-InterfaceIndex\s+\$env/);
});

test('missing transport proof is a failure, never a fabricated green status', () => {
  assert.match(egress, /pub async fn preflight_xray_server\(/);
  // The first attempt and the retry share one ceiling, so a dead endpoint
  // cannot hold the connect button for ten seconds.
  assert.match(egress, /const PREFLIGHT_BUDGET: Duration = Duration::from_millis\(2200\)/);
  assert.match(egress, /preflight_attempt\(client\.clone\(\), Duration::from_millis\(1200\)\)/);
  assert.match(egress, /let retry_budget = PREFLIGHT_BUDGET\s*\.saturating_sub\(started\.elapsed\(\)\)/);
  assert.match(egress, /probe_egress\(client\)\.await\.is_some\(\)/);
  assert.match(tunHealth, /pub fn xray_failure_diagnosis/);
  assert.match(service, /verify_tunnel_path\(/);
  assert.match(service, /last_tunnel_proof: proof/);
});
