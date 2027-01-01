import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

// Checkout on Windows rewrites line endings, so compare against LF text.
const read = path =>
  readFileSync(new URL(`../${path}`, import.meta.url), 'utf8').replace(/\r\n/g, '\n');

const protocol = read('service/src/protocol.rs');
const state = read('service/src/killswitch/state.rs');
const plan = read('service/src/killswitch/plan.rs');
const server = read('service/src/ipc/server.rs');
const peer = read('service/src/ipc/peer.rs');
const pipe = read('service/src/ipc/pipe.rs');
const host = read('service/src/host.rs');
const engine = read('service/src/tunnel/engine.rs');
const runtime = read('service/src/runtime.rs');
const spec = read('service/src/tunnel/spec.rs');
const process = read('service/src/tunnel/process.rs');
const integrity = read('service/src/tunnel/integrity.rs');
const netcheck = read('service/src/tunnel/netcheck.rs');
const config = read('service/src/tunnel/config.rs');
const protector = read('service/src/protector.rs');
const manifest = read('src-tauri/tauri.conf.json');
const setupInstaller = read('setup/src/install.rs');
const buildSetup = read('scripts/build-setup.ps1');
const build = read('src-tauri/build.rs');
const clientService = read('src-tauri/src/service.rs');
const desktop = read('src-tauri/src/vpn_engine.rs');
const app = read('ui/app.js');
const protectionController = read('ui/features/protection/controller.js');

test('the watchdog never re-locks the engine it already holds', () => {
  const engine = read('service/src/tunnel/engine.rs');
  // `health_tick` holds the operation lock while it repairs; a nested `stop()`
  // would deadlock a std Mutex and freeze the service, so the repair path uses
  // the lock-free body instead.
  assert.match(engine, /fn stop_owned\(/);
  assert.match(engine, /pub fn stop\(&self\) -> Result<\(\), Failure> \{[\s\S]{0,400}self\.stop_owned\(\)/);
  const restart = engine.split('fn restart(')[1].split('fn shutdown(')[0];
  assert.doesNotMatch(restart, /self\.stop\(\)/);
  // The repair does not stop the tunnel either: a VPN the user turned on keeps
  // retrying and never switches itself off.
  assert.doesNotMatch(restart, /self\.stop_owned\(\)/);
  assert.match(restart, /report\.phase = Phase::Repairing/);
});

test('the service command set is closed: no path, program or shell argument', () => {
  const enumBody = protocol.split('pub enum Command {')[1].split('\n}')[0];
  assert.match(enumBody, /KillSwitchSet \{ enabled: bool \}/);
  assert.match(enumBody, /EndpointSet \{ host: String, port: u16 \}/);
  assert.match(enumBody, /TunnelStart \{ tunnel: TunnelSpec \}/);
  // A command that could carry an executable or a command line would turn the
  // pipe into an elevation primitive.
  for (const forbidden of ['path', 'exe', 'argv', 'args', 'command_line', 'shell', 'script']) {
    assert.doesNotMatch(enumBody, new RegExp(`\\b${forbidden}\\b`, 'i'));
  }
  assert.match(protocol, /#\[serde\(deny_unknown_fields, tag = "command"\)\]/);
});

test('the tunnel description carries a session, never a configuration', () => {
  const specBody = protocol.split('pub struct TunnelSpec {')[1].split('\n}')[0];
  assert.match(specBody, /pub session: serde_json::Value/);
  assert.match(specBody, /pub probe_password: String/);
  assert.match(specBody, /pub kill_switch: bool/);
  // The client cannot name an adapter, a route, a DNS server or a binary.
  assert.doesNotMatch(specBody, /adapter/);
  assert.doesNotMatch(specBody, /route/);
  assert.doesNotMatch(specBody, /dns_server/);
  // It is the service that builds the document from the pinned builder.
  assert.match(spec, /build_tun_config_split\(/);
  assert.match(spec, /enforce_invariants/);
});

test('the generated document is checked against fixed invariants', () => {
  assert.match(config, /pub fn enforce_invariants/);
  assert.match(config, /pub const ADAPTER_NAME: &str = "ByMeVPN"/);
  for (const invariant of ['autoSystemRoutingTable', 'autoSystemWfpBlockLeak', '127.0.0.1']) {
    assert.match(config, new RegExp(invariant));
  }
});

test('protection is claimed only after the kernel filter set was verified', () => {
  assert.match(state, /\(Arming, PlanVerified\) => Active/);
  assert.match(state, /fn verified\(self\) -> bool \{\n        matches!\(self, State::Active\)/);
  assert.match(state, /fn blocking\(self\) -> bool/);
  // A failed arm blocks but never reports protection.
  assert.match(state, /\(Arming, PlanFailed\) => Failed/);
  assert.match(state, /\(Recovering, PlanStuck\) => RecoveryRequired/);
});

test('the kill switch is armed before traffic and released after cleanup', () => {
  const startIndex = engine.indexOf('pub fn start(');
  const armIndex = engine.indexOf('self.protector.arm()', startIndex);
  const launchIndex = engine.indexOf('self.launch(&prepared)', startIndex);
  assert.ok(armIndex > 0 && launchIndex > armIndex, 'arm must come before the core starts');
  const stopIndex = engine.indexOf('pub fn stop(');
  const cleanupIndex = engine.indexOf('netcheck::cleanup_adapter()', stopIndex);
  const disarmIndex = engine.indexOf('self.protector.disarm()', stopIndex);
  assert.ok(cleanupIndex > 0 && disarmIndex > cleanupIndex, 'disarm must come after cleanup');
});

test('every restart cleanup is checked before a new Xray core is launched', () => {
  const restart = engine.split('fn restart(')[1].split('/// Stops everything for a service shutdown.')[0];
  assert.match(restart, /let cleanup = netcheck::cleanup_adapter\(\);[\s\S]*?cleanup_failure\(&cleanup, gone\)[\s\S]*?return;/);
  assert.match(restart, /if let Err\(problem\) = self\.launch\(&prepared\)[\s\S]*?let cleanup = netcheck::cleanup_adapter\(\);[\s\S]*?cleanup_failure\(&cleanup, gone\)/);
  assert.doesNotMatch(restart, /let _ = netcheck::cleanup_adapter\(\)/);
});

test('an Idle report does not bypass cleanup when WFP still has an owned policy', () => {
  assert.match(engine, /let \(phase, tracked_switch\) = self\s*\.report\s*\.lock\(\)/);
  assert.match(engine, /let kernel_switch = self\.protector\.switch_status\(\)/);
  assert.match(engine, /phase == Phase::Idle[\s\S]*?!kernel_switch\.blocking[\s\S]*?!kernel_switch\.requested/);
});

test('adapter-table read errors cannot be mistaken for an absent adapter', () => {
  const netcheck = read('service/src/tunnel/netcheck.rs');
  const engine = read('service/src/tunnel/engine.rs');
  assert.match(netcheck, /pub fn adapter_presence\(\) -> Option<bool>/);
  assert.match(netcheck, /fn confirmed_adapter_absence\(presence: Option<bool>\) -> bool/);
  assert.match(netcheck, /matches!\(presence, Some\(false\)\)/);
  assert.match(netcheck, /pub fn adapter_gone\(\) -> bool\s*\{\s*confirmed_adapter_absence\(adapter_presence\(\)\)/);
  assert.match(engine, /wait_until\(ADAPTER_RELEASE, \|\| netcheck::adapter_gone\(\)\)/);
});

test('route or DNS restoration failure keeps Kill Switch armed until cleanup succeeds', () => {
  const netcheck = read('service/src/tunnel/netcheck.rs');
  const engine = read('service/src/tunnel/engine.rs');
  assert.match(netcheck, /pub struct CleanupReport[\s\S]*?pub routes_ok: bool[\s\S]*?pub dns_ok: bool/);
  assert.match(netcheck, /pub fn safe_to_release\(&self, adapter_gone: bool\)[\s\S]*?adapter_gone \|\| \(self\.routes_ok && self\.dns_ok\)/);
  assert.match(engine, /if let Some\(problem\) = cleanup_failure\(&cleanup, gone\)[\s\S]*?return Err\(problem\)/);
  assert.match(engine, /self\.reset_after_failure\(cleanup_problem\.is_none\(\)\)/);
  assert.match(engine, /network_restored && self\.protector\.switch_status\(\)\.blocking/);
});

test('a failed Kill Switch disarm remains tracked for a later cleanup attempt', () => {
  assert.match(engine, /let still_armed = self\.protector\.switch_status\(\)\.blocking/);
  assert.match(engine, /report\.kill_switch = still_armed/);
});

test('the IPC selftest refuses to arm protection without a real tunnel', () => {
  const host = read('service/src/host.rs');
  const selftest = host.split('pub fn ipc_selftest()')[1].split('pub fn ipc_status()')[0];
  assert.match(selftest, /Command::KillSwitchSet \{ enabled: true \}/);
  assert.match(selftest, /let rejected = client\s*\.call\(Command::KillSwitchSet \{ enabled: true \}\)\s*\.is_err\(\)/);
  assert.match(selftest, /filters\.installed == 0/);
  assert.match(selftest, /Command::EndpointClear/);
  assert.match(selftest, /endpoint_configured && status\.network\.endpoint_addresses == 0/);
  assert.match(selftest, /endpoint_cleared/);
  assert.match(selftest, /arm_without_tunnel_refused/);
});

test('service shutdown retries the full ordered stop when WFP remains blocking', () => {
  const runtime = read('service/src/runtime.rs');
  const body = runtime.split('pub fn shutdown(&self)')[1].split('/// A runtime that may not exist yet.')[0];
  assert.match(body, /self\.tunnel\.shutdown\(\)/);
  assert.match(body, /self\.tunnel\.reconcile_protection\(\)/);
  assert.doesNotMatch(body, /self\.protector\.reconcile\(\)/);
});

test('the service watchdog retries blocking filters after requested becomes false', () => {
  const runtime = read('service/src/runtime.rs');
  const body = runtime.split('pub fn reconcile(&self)')[1].split('/// Stops the tunnel and releases the switch')[0];
  assert.match(body, /self\.tunnel\.reconcile_protection\(\)/);
  assert.doesNotMatch(body, /self\.protector\.reconcile\(\)/);
  assert.match(body, /self\.tunnel\.health_tick\(\)/);
});

test('KillSwitchReconcile retries stale blocking filters when requested is already false', () => {
  const runtime = read('service/src/runtime.rs');
  assert.match(runtime, /Command::KillSwitchReconcile => \{\s+self\.tunnel\.reconcile_protection\(\)\?/);
});

test('EndpointSet and EndpointClear are serialized by the tunnel lifecycle', () => {
  const runtime = read('service/src/runtime.rs');
  const engine = read('service/src/tunnel/engine.rs');
  assert.match(runtime, /Command::EndpointSet \{ host, port \} => \{[\s\S]*?self\.tunnel\.set_endpoint\(endpoint\)\?/);
  assert.match(runtime, /Command::EndpointClear => \{\s+self\.tunnel\.clear_endpoint\(\)\?/);
  const setEndpoint = engine.split('pub fn set_endpoint(')[1].split('/// Clears endpoint state')[0];
  const clearEndpoint = engine.split('pub fn clear_endpoint(')[1].split('/// Reconciles user intent')[0];
  assert.match(setEndpoint, /self\s*\.op\s*\.lock\(\)/);
  assert.match(setEndpoint, /current\.endpoint != endpoint/);
  assert.match(setEndpoint, /endpoint_ready\(\)/);
  assert.match(setEndpoint, /if matches!\(phase, Phase::Connected \| Phase::Repairing\) && switch\.requested/);
  assert.match(setEndpoint, /state\.state != "active" \|\| !state\.blocking \|\| !filters\.verified/);
  assert.match(clearEndpoint, /self\s*\.op\s*\.lock\(\)/);
  assert.match(clearEndpoint, /self\.stop_owned\(\)\?/);
  assert.match(clearEndpoint, /self\.protector\.set_endpoint\(None\)/);
  assert.doesNotMatch(runtime, /self\.protector\.set_endpoint\(/);
});

test('disabling Kill Switch in Failed/Idle state must clean the network before removing WFP', () => {
  const lifecycle = engine.split('pub fn set_kill_switch(')[1].split('/// Reconciles user intent')[0];
  assert.match(lifecycle, /else if phase == Phase::Connected && network_ready/);
  assert.match(lifecycle, /else if phase != Phase::Idle \|\| was_enabled \|\| requested \|\| blocking \{\s*self\.stop_owned\(\)\?/);
  assert.doesNotMatch(lifecycle, /else \{\s*if was_enabled \|\| requested \{\s*self\.protector\.disarm\(\)/);
});

test('an enabled Kill Switch is idempotent only when the kernel plan is verified', () => {
  const block = engine.split('pub fn set_kill_switch(')[1].split('/// Stops the tunnel and returns the machine')[0];
  assert.match(block, /let filters = self\.protector\.filters\(\)/);
  assert.match(block, /if was_enabled\s*&& requested\s*&& blocking\s*&& switch\.state == "active"\s*&& filters\.verified/);
  assert.match(block, /self\.protector\.arm\(\)/);
});

test('manual Kill Switch changes update the tunnel lifecycle before stop', () => {
  assert.match(engine, /pub fn set_kill_switch\(&self, enabled: bool\)/);
  assert.match(engine, /self\.protector\.arm\(\)[\s\S]*?report\.kill_switch = true/);
  assert.match(engine, /self\.protector\.disarm\(\)[\s\S]*?report\.kill_switch = false/);
  assert.match(runtime, /Command::KillSwitchSet \{ enabled \} => \{\s+self\.tunnel\.set_kill_switch\(enabled\)/);
});

test('the kill switch covers both families and DNS bypass', () => {
  assert.match(plan, /for family in \[Family::V4, Family::V6\]/);
  assert.match(plan, /RuleKind::BlockAll/);
  assert.match(plan, /RuleKind::BlockDnsBypass/);
  assert.match(plan, /RuleKind::PermitEndpoint/);
  assert.match(plan, /RuleKind::PermitTunnel/);
  assert.match(plan, /PROVIDER_NAME/);
});

test('WFP objects are project-owned and installed transactionally', () => {
  const wfp = read('service/src/wfp.rs');
  assert.match(wfp, /PROVIDER_GUID: GUID = GUID::from_u128/);
  assert.match(wfp, /SUBLAYER_GUID: GUID = GUID::from_u128/);
  // A sublayer cannot name a provider that was never registered.
  assert.match(wfp, /FwpmProviderAdd0/);
  assert.match(wfp, /FwpmProviderDeleteByKey0/);
  assert.match(wfp, /FwpmTransactionBegin0/);
  assert.match(wfp, /FwpmTransactionCommit0/);
  assert.match(wfp, /FwpmTransactionAbort0/);
  // The session must stay persistent so filters survive a service crash.
  assert.doesNotMatch(wfp, /flags\s*=\s*FWPM_SESSION_FLAG_DYNAMIC/);
  // Removal is by our provider key only; no global WFP flush, no firewall API.
  assert.doesNotMatch(wfp, /FwpmEngineRemoveAllObjects/);
  assert.doesNotMatch(wfp, /NetFw/);
});

test('a service restart clears stale filters instead of blocking the machine', () => {
  const start = protector.indexOf('pub fn start()');
  const body = protector.slice(start, start + 2000);
  assert.match(body, /count_own/);
  assert.match(body, /remove_all_own/);
  // Boot must never adopt leftover filters as if they were verified protection.
  assert.doesNotMatch(body, /PlanVerified/);
});

test('the core is a supervised child of the service, not of the app', () => {
  assert.match(process, /JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE/);
  assert.match(process, /AssignProcessToJobObject/);
  assert.match(process, /fn stop\(&mut self/);
  // The client no longer spawns the VPN core or kills a tunnel itself.
  assert.doesNotMatch(clientService, /xray\.exe/);
  assert.doesNotMatch(clientService, /\.child\.kill\(\)/);
  assert.doesNotMatch(clientService, /wintun/);
  assert.match(desktop, /Command::TunnelStart/);
});

test('only the pinned engine binaries are ever executed', () => {
  assert.match(integrity, /pub fn verify_engine_dir/);
  assert.match(integrity, /pub fn publish_verified/);
  assert.match(integrity, /XRAY_SHA256/);
  assert.match(integrity, /WINTUN_SHA256/);
  // The engine runs from the service's own protected directory.
  assert.match(host, /install_engine/);
  assert.match(read('service/src/tunnel/install.rs'), /harden_directory/);
});

test('routing databases are pinned to the same immutable release as Android', () => {
  const pins = read('service/src/tunnel/pins.rs');
  const setup = read('scripts/setup-runtime.ps1');
  const integrity = read('service/src/tunnel/integrity.rs');
  assert.match(pins, /ROUTING_DATA_RELEASE: &str = "202612290344"/);
  assert.match(pins, /GEOIP_SHA256: &str = "ee2eef2e340ee28729eb2a81929e20fc4662a98151f893f1a04bf4b275606ffc"/);
  assert.match(pins, /GEOSITE_SHA256: &str = "ec84273c9e8512618f0d0afd3b582034b35748b64d903990ba48eb7e9af694dd"/);
  assert.match(setup, /\$routingDataRelease = Get-PinnedValue "ROUTING_DATA_RELEASE"/);
  assert.match(setup, /Name = "geoip\.dat"; Pin = "GEOIP_SHA256"/);
  assert.match(setup, /Name = "geosite\.dat"; Pin = "GEOSITE_SHA256"/);
  assert.match(setup, /Verify-FileHash \$target \$expectedHash/);
  assert.match(setup, /Verify-FileHash \$temporary \$expectedHash/);
  assert.match(setup, /Loyalsoldier\/v2ray-rules-dat\/releases\/download\/\$routingDataRelease/);
  assert.match(integrity, /verify_pinned_file\(&directory\.join\(GEOIP_FILE\), GEOIP_SHA256\)/);
  assert.match(integrity, /verify_pinned_file\(&directory\.join\(GEOSITE_FILE\), GEOSITE_SHA256\)/);
});

test('the service publishes the routing databases the config names', () => {
  const install = read('service/src/tunnel/install.rs');
  const pins = read('service/src/tunnel/pins.rs');
  // The generated config resolves geoip:*/geosite:* names, so the databases
  // must be copied beside the core. Publishing only xray.exe and wintun.dll
  // made the core reject every configuration with "server not suitable".
  assert.match(pins, /GEOIP_FILE/);
  assert.match(pins, /GEOSITE_FILE/);
  assert.match(install, /publish_data_file\(&source\.join\(name\)/);
  assert.match(install, /for \(name, expected\) in \[\(GEOIP_FILE, GEOIP_SHA256\), \(GEOSITE_FILE, GEOSITE_SHA256\)\]/);
  assert.match(install, /verify_pinned_file\(&source\.join\(name\), expected\)/);
  assert.match(integrity, /pub fn verify_data_file/);
  assert.match(integrity, /\[XRAY_FILE, WINTUN_FILE, GEOIP_FILE, GEOSITE_FILE\]/);
  // The databases are removed with the rest of the engine.
  assert.match(install, /for name in \[XRAY_FILE, WINTUN_FILE, GEOIP_FILE, GEOSITE_FILE\]/);
});

test('route and IPv6 evidence comes from Windows itself', () => {
  assert.match(netcheck, /GetBestRoute2/);
  assert.match(netcheck, /GetAdaptersAddresses/);
  assert.match(netcheck, /pub fn ipv6_leak/);
  // A route's raw metric is not the answer: Windows adds the interface metric.
  assert.doesNotMatch(netcheck, /row\.Metric < value/);
});

test('the pipe is local-only, access-controlled and identity-checked', () => {
  assert.match(pipe, /PIPE_REJECT_REMOTE_CLIENTS/);
  assert.match(pipe, /D:\(A;;GA;;;SY\)\(A;;GA;;;IU\)/);
  assert.match(pipe, /MAX_FRAME_BYTES/);
  assert.match(pipe, /CancelIoEx/);
  assert.match(peer, /GetNamedPipeClientProcessId/);
  assert.match(peer, /QueryFullProcessImageNameW/);
  assert.match(peer, /TokenUser/);
  // The recorded content of the client matters, not only its path.
  assert.match(peer, /verify_client_image/);
  assert.match(host, /client_sha256/);
  assert.match(server, /valid_nonce/);
  assert.match(server, /replay\.accept\(seq\)/);
});

test('the installer registers the service and publishes the engine', () => {
  // The service travels inside the installer payload and is registered with
  // the same command the app's own repair uses.
  assert.match(buildSetup, /service\/ByMeVPNService\.exe/);
  assert.match(buildSetup, /vendor\/runtime\/windows-x64/);
  assert.match(setupInstaller, /const SERVICE_NAME: &str = "ByMeVPNService";/);
  assert.match(setupInstaller, /"--install",/);
  assert.match(setupInstaller, /"--client",/);
  assert.match(setupInstaller, /"--engine",/);
  assert.match(setupInstaller, /"--uninstall"/);
  assert.match(setupInstaller, /const ENGINE_DIR: &str = "vendor\/runtime\/windows-x64";/);
  assert.match(host, /SERVICE_CONFIG_FAILURE_ACTIONS/);
  assert.match(host, /SC_ACTION_RESTART/);
});

test('the client no longer elevates and never falls back to elevation', () => {
  assert.doesNotMatch(build, /requireAdministrator/);
  assert.match(build, /let execution_level = "asInvoker"/);
  assert.doesNotMatch(clientService, /shell32|ShellExecute.*runas/);
});

test('the UI shows the service state and never invents protection', () => {
  assert.match(protectionController, /invoke\('kill_switch_status'\)/);
  assert.match(app, /function refreshAdvancedStatus\(\)\s*\{\s*return protectionController\.refreshAdvancedStatus\(\);/);
  assert.match(app, /function setKillSwitchEnabled\(enabled\)\s*\{\s*return protectionController\.setKillSwitchEnabled\(enabled\);/);
  assert.match(protectionController, /invoke\('kill_switch_set', \{ enabled: true \}\)/);
  assert.match(protectionController, /invoke\('kill_switch_set', \{ enabled: false \}\)/);
  assert.match(protectionController, /invoke\('service_status'\)/);
  assert.match(protectionController, /function killSwitchDescription\(status\)/);
  assert.match(protectionController, /function serviceStatusText\(status\)/);
  assert.match(protectionController, /killswitch_unavailable/);
  // The old claim that protection does not exist must be gone.
  assert.doesNotMatch(app, /Полная аварийная блокировка пока не реализована/);
  assert.doesNotMatch(app, /Full kill switch protection is not available yet/);
});
