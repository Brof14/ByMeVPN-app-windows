import test from 'node:test';
import { readServiceSource } from './helpers/service-source.mjs';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const service = readServiceSource();
const engine = read('service/src/tunnel/engine.rs');
const spec = read('service/src/tunnel/spec.rs');
const config = read('service/src/tunnel/config.rs');
const egress = read('src-tauri/src/egress.rs');
const netcheck = read('service/src/tunnel/netcheck.rs');
const errors = read('service/src/errors.rs');

const connectPath = () =>
  service.slice(
    service.indexOf('pub async fn vpn_start('),
    service.indexOf('pub async fn vpn_stop('),
  );

test('the selected server is proven without a TUN before the tunnel is built', () => {
  const start = connectPath();
  const probe = start.indexOf('crate::vpn_engine::probe(spec.clone())');
  const tunnel = start.indexOf('crate::vpn_engine::start(spec)');
  assert.ok(probe > 0 && tunnel > probe, 'the TUN-free proof must run first');
  assert.match(start, /if !probe\.running \|\| !probe\.listener \{/);
  // The service builds a document with no TUN inbound for that proof.
  assert.match(spec, /config::preflight_attestation_config\(&built\)/);
  assert.match(config, /pub fn preflight_attestation_config\(/);
  assert.match(config, /"inbounds": \[probe\]/);
  assert.match(config, /"outboundTag": "proxy"/);
  // A failed proof runs no privileged operation at all.
  assert.match(start, /Маршруты Windows не менялись/);
});

test('a connected tunnel without Kill Switch remains running during reconciliation', () => {
  const method = engine.split('pub fn reconcile_protection(')[1].split('/// Stops the tunnel and returns the machine')[0];
  assert.match(method, /if matches!\(phase, Phase::Connected \| Phase::Repairing\) \{[\s\S]*?if switch\.requested \{[\s\S]*?if switch\.blocking \{[\s\S]*?self\.stop_owned\(\)\?;[\s\S]*?return Ok\(\(\)\);[\s\S]*?self\.update\(\|report\| report\.kill_switch = false\);\s+return Ok\(\(\)\);/);
});

test('Kill Switch reconciliation shares the tunnel operation mutex', () => {
  const method = engine.split('pub fn reconcile_protection(')[1].split('/// Stops the tunnel and returns the machine')[0];
  assert.match(method, /self\s*\.op\s*\.lock\(\)/);
  assert.match(method, /let switch = self\.protector\.switch_status\(\)/);
  assert.match(method, /if switch\.blocking \{\s*if phase == Phase::Connected && network_ready/);
  assert.match(method, /if switch\.requested \{[\s\S]*?self\.protector\.reconcile\(\)/);
  assert.match(method, /self\.stop_owned\(\)\?/);
});

test('a new connection retries cleanup of a previous failed or interrupted tunnel first', () => {
  const start = engine.slice(
    engine.indexOf('pub fn start('),
    engine.indexOf('/// Starts the core and waits for the adapter', engine.indexOf('pub fn start(')),
  );
  assert.match(start, /let phase = self\.phase\(\)/);
  assert.match(start, /let switch = self\.protector\.switch_status\(\);\s*if phase != Phase::Idle \|\| switch\.blocking \|\| switch\.requested \{\s*self\.stop_owned\(\)\?/);
  assert.match(start, /self\.stop_owned\(\)\?;[\s\S]*?self\.ensure_engine\(\)\?/);
});

test('the service starts the core only after the kill switch is armed', () => {
  const start = engine.indexOf('pub fn start(');
  const body = engine.slice(start, engine.indexOf('fn launch(', start));
  assert.match(body, /if spec\.kill_switch \{/);
  assert.match(body, /self\.protector\.set_endpoint\(Some\(prepared\.endpoint\.clone\(\)\)\)/);
  const arm = body.indexOf('self.protector.arm()');
  assert.ok(arm > 0, 'the switch is armed inside the start path');
  assert.match(body, /let cleanup = netcheck::cleanup_adapter\(\);[\s\S]*?cleanup_failure\(&cleanup, gone\)/,
    'a refused arm must restore adapter routes and DNS before disarming');
  assert.match(body, /self\.reset_after_failure\(cleanup_problem\.is_none\(\)\)/,
    'a failed cleanup must keep the kernel protection armed');
});

test('an unproven traffic check keeps a running tunnel instead of failing the connect', () => {
  const start = connectPath();
  // A slow first HTTPS request over a fresh Wintun adapter is a warm-up, not a
  // dead server: an inconclusive proof leaves the session running.
  assert.doesNotMatch(start, /Не удалось подтвердить подключение/);
  assert.doesNotMatch(start, /Сервер отвечает слишком медленно/);
  // Only definite breakage rolls the tunnel back.
  assert.match(start, /if proof == TunnelProof::RoutingBypass \{/);
  assert.match(start, /crate::vpn_engine::stop\(\)\.await\.ok\(\);/);
  assert.match(start, /let verified_ip = proof\.verified_ip\(\)/);
  assert.match(start, /egress_verified: verified_ip\.is_some\(\)/);
  // Nothing on the connect path may hold the button for four seconds or more.
  assert.doesNotMatch(start, /Duration::from_secs\((?:[4-9]|\d{2,})\)/);
  assert.match(egress, /TrafficObservedUnverified/);
  assert.match(egress, /BaselineUnavailable/);
});

test('a refused start rolls routes and DNS back before it reports failure', () => {
  const body = engine.slice(engine.indexOf('fn abort_start('), engine.indexOf('fn reset_after_failure('));
  assert.match(body, /self\.release_core\(\)/);
  assert.match(body, /let cleanup = netcheck::cleanup_adapter\(\)/);
  assert.match(body, /cleanup_failure\(&cleanup, gone\)/);
  assert.match(body, /self\.reset_after_failure\(cleanup_problem\.is_none\(\)\)/);
  assert.match(body, /Phase::Failed/);
  const start = engine.indexOf('pub fn start(');
  assert.match(
    engine.slice(start, start + 5000),
    /let cleanup_problem = self\.abort_start\(&error\);\s*Err\(cleanup_problem\.unwrap_or\(error\)\)/,
  );
});

test('missing transport proof is a failure, never a fabricated green status', () => {
  assert.match(egress, /pub async fn preflight_xray_server\(/);
  // The first attempt and the retry share one ceiling, so a dead endpoint
  // cannot hold the connect button for ten seconds.
  assert.match(egress, /const PREFLIGHT_BUDGET: Duration = Duration::from_millis\(2200\)/);
  assert.match(egress, /preflight_attempt\(client\.clone\(\), Duration::from_millis\(1200\)\)/);
  assert.match(egress, /let retry_budget = PREFLIGHT_BUDGET\s*\.saturating_sub\(started\.elapsed\(\)\)/);
  assert.match(egress, /probe_egress\(client\)\.await\.is_some\(\)/);
  assert.match(service, /verify_tunnel_path\(/);
  assert.match(service, /last_tunnel_proof: proof/);
  // The service reports a failure with a reason the UI can show.
  assert.match(read('service/src/tunnel/process.rs'), /Не удалось запустить VPN/);
  assert.match(errors, /Windows не создала сетевой адаптер VPN/);
  assert.match(errors, /Windows не применила маршруты VPN/);
});

test('the adapter, routes and DNS are verified by the service, not by text parsing', () => {
  assert.match(netcheck, /adapter_state\(\)/);
  assert.match(netcheck, /tunnel_owns_defaults/);
  assert.match(netcheck, /dns_servers/);
  // A start that never produced a usable adapter is a failure.
  assert.match(engine, /let evidence = self\.wait_for_adapter\(ADAPTER_DEADLINE\)/);
  assert.match(engine, /if !evidence\.usable\(\)/);
  assert.match(engine, /let evidence = self\.wait_for_routes\(evidence\)/);
  assert.match(engine, /if !evidence\.routes_v4/);
  // Windows' own best-route selection decides, not a raw metric comparison.
  assert.match(netcheck, /pub fn best_route_luid\(destination: IpAddr\) -> Option<u64>/);
  assert.match(netcheck, /tunnel_owns_defaults/);
});
