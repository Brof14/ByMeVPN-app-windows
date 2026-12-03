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
const manifest = read('src-tauri/tauri.conf.json');
const hooks = read('src-tauri/windows/installer-hooks.nsh');
const build = read('src-tauri/build.rs');
const app = read('ui/app.js');

test('the service command set is closed: no path, program or shell argument', () => {
  const enumBody = protocol.split('pub enum Command {')[1].split('\n}')[0];
  assert.match(enumBody, /KillSwitchSet \{ enabled: bool \}/);
  assert.match(enumBody, /EndpointSet \{ host: String, port: u16 \}/);
  // A command that could carry an executable or a command line would turn the
  // pipe into an elevation primitive.
  for (const forbidden of ['path', 'exe', 'argv', 'args', 'command_line', 'shell', 'script']) {
    assert.doesNotMatch(enumBody, new RegExp(`\\b${forbidden}\\b`, 'i'));
  }
  assert.match(protocol, /#\[serde\(deny_unknown_fields, tag = "command"\)\]/);
});

test('endpoint arguments cannot smuggle a path or a shell line', () => {
  assert.match(protocol, /host\.contains\("\.\."\)/);
  assert.match(protocol, /starts_with\('-'\)/);
  assert.match(protocol, /labels < 2/);
  assert.match(protocol, /!host\.is_ascii\(\)/);
  assert.match(protocol, /':', ';', '&'/);
});

test('protection is claimed only after the kernel filter set was verified', () => {
  assert.match(state, /\(Arming, PlanVerified\) => Active/);
  assert.match(state, /fn verified\(self\) -> bool \{\n        matches!\(self, State::Active\)/);
  assert.match(state, /fn blocking\(self\) -> bool/);
  // A failed arm blocks but never reports protection.
  assert.match(state, /\(Arming, PlanFailed\) => Failed/);
  assert.match(state, /\(Recovering, PlanStuck\) => RecoveryRequired/);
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

test('the pipe is local-only, access-controlled and identity-checked', () => {
  assert.match(pipe, /PIPE_REJECT_REMOTE_CLIENTS/);
  assert.match(pipe, /D:\(A;;GA;;;SY\)\(A;;GA;;;IU\)/);
  assert.match(pipe, /MAX_FRAME_BYTES/);
  assert.match(pipe, /CancelIoEx/);
  assert.match(peer, /GetNamedPipeClientProcessId/);
  assert.match(peer, /QueryFullProcessImageNameW/);
  assert.match(peer, /TokenUser/);
  assert.match(server, /valid_nonce/);
  assert.match(server, /replay\.accept\(seq\)/);
});

test('the installer registers, replaces and removes the service', () => {
  assert.match(manifest, /"installerHooks": "windows\/installer-hooks\.nsh"/);
  assert.match(manifest, /"\.\.\/service-bin\/": "service\/"/);
  assert.match(hooks, /NSIS_HOOK_PREINSTALL/);
  assert.match(hooks, /NSIS_HOOK_POSTINSTALL/);
  assert.match(hooks, /--install --client/);
  assert.match(hooks, /NSIS_HOOK_PREUNINSTALL/);
  assert.match(hooks, /--uninstall/);
  assert.match(host, /SERVICE_CONFIG_FAILURE_ACTIONS/);
  assert.match(host, /SC_ACTION_RESTART/);
});

test('the client still elevates until tunnel creation moves into the service', () => {
  // Removing this without moving the privileged tunnel path would break
  // connecting for every existing user.
  assert.match(build, /requireAdministrator/);
  assert.match(build, /BYMEVPN_NO_ADMIN_MANIFEST/);
});

test('the UI shows the service state and never invents protection', () => {
  assert.match(app, /invoke\('kill_switch_status'\)/);
  assert.match(app, /invoke\('kill_switch_set', \{ enabled \}\)/);
  assert.match(app, /function killSwitchDescription\(status\)/);
  assert.match(app, /killswitch_unavailable/);
  // The old claim that protection does not exist must be gone.
  assert.doesNotMatch(app, /Полная аварийная блокировка пока не реализована/);
  assert.doesNotMatch(app, /Full kill switch protection is not available yet/);
});
