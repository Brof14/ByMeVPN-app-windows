import test from 'node:test';
import { bootFrontend } from './helpers/boot-frontend.mjs';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const js = read('ui/app.js');
const css = read('ui/styles.css');
const protectionController = read('ui/features/protection/controller.js');

function makeHarness() {
  const sandbox = createContext({
    document: {
      getElementById: () => null,
      querySelector: () => null,
      querySelectorAll: () => [],
      addEventListener() {},
      documentElement: { lang: 'ru' }
    },
    navigator: { language: 'ru-RU' },
    window: {},
    console,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval
  });
  bootFrontend(sandbox, runInContext);
  return { run: code => runInContext(code, sandbox) };
}

test('server search text survives latency updates and language changes', () => {
  const app = makeHarness();
  app.run("state.servers = [{ code: 'de', name: 'Германия' }]; filterServers('гер');");
  assert.equal(app.run('state.serverSearchQuery'), 'гер');
  app.run('renderServersList();');
  assert.equal(app.run('state.serverSearchQuery'), 'гер');
});

test('latency values keep their Android-aligned presentation states', () => {
  const app = makeHarness();
  assert.equal(app.run('serverLatencyPresentation({ ping: 42 }).tone'), 'measured');
  assert.equal(app.run('serverLatencyPresentation({ ping: 42 }).label'), '42 ms');
  assert.equal(app.run('serverLatencyPresentation({ ping: -2 }).tone'), 'failed');
  assert.equal(app.run('serverLatencyPresentation({ ping: -3 }).tone'), 'checking');
  assert.equal(app.run('serverLatencyPresentation({ ping: -4 }).tone'), 'queued');
  assert.equal(app.run('serverLatencyPresentation({ ping: 0 }).tone'), 'unknown');
});

test('account snapshot orchestration is isolated behind one stateful controller', () => {
  const account = read('ui/features/account/snapshot-controller.js');
  assert.match(js, /const accountSnapshotController = window\.ByMeVPNAccountSnapshotController\.create/);
  assert.match(js, /function refreshAccountSnapshot\(notify = false\)\s*\{\s*return accountSnapshotController\.refresh\(notify\);/);
  assert.match(account, /const pending = inFlight;/);
  assert.match(account, /if \(pending\?\.epoch === epoch\)/);
  assert.match(account, /if \(notify\) pending\.notify = true;/);
  assert.match(account, /if \(inFlight === entry\) inFlight = null;/);
  assert.match(account, /if \(entry\.notify\) showToast\('Данные аккаунта обновлены'\)/);
  assert.match(account, /devicesGeneration === state\.devicesRefreshGeneration/);
});

test('sign-in errors render beside the field and the retry panel can appear', () => {
  assert.match(js, /function setFieldError\(errorId, message, inputId = ''\)/);
  assert.match(js, /setFieldError\('login-auth-error', message\)/);
  assert.match(js, /setFieldError\('register-auth-error', message\)/);
  assert.match(js, /setFieldError\('register-password-confirm-error'/);
  assert.match(js, /function validEmailFormat\(email\)/);
  assert.match(js, /recovery\?\.classList\.toggle\('hidden', !restoreFailed\)/);
  assert.doesNotMatch(js, /btn\.textContent = visible \? '🙈' : '👁'/);
});

test('auth field icons are bounded and feedback styles exist', () => {
  assert.match(css, /\.field-icon\s*\{[^}]*width:\s*18px/s);
  assert.match(css, /\.btn-password-toggle svg\s*\{[^}]*width:\s*18px/s);
  assert.match(css, /\.btn-password-toggle\[aria-pressed="true"\] \.auth-eye-slash\s*\{\s*display:\s*inline/s);
  assert.match(css, /\.auth-form-error\s*\{[^}]*border-radius:\s*10px/s);
  assert.match(css, /\.auth-field-error,\s*\n\.auth-form-error\s*\{[^}]*color:\s*#ff8f96/s);
});

test('the desktop and mobile styles no longer carry the retired sapphire palette', () => {
  for (const file of ['ui/styles.css', 'ui/mobile-parity.css', 'ui/desktop-layout.css', 'ui/winter.css', 'ui/index.html']) {
    const sheet = read(file);
    assert.doesNotMatch(
      sheet,
      /#(?:030a1a|040c1e|07122a|0a1836|0c1d40|0e2046|10244a|13264c|152b55|16294c|172734|1a2b4c|1b3664|1d3359|243a63|2b4d82|35548a|4a4f4d|6d86ab|7186a7|7f93b3|8296b5|8598b6|8da2c0|9db0cc|a8bacf|b5c6df|cfe1f7|dbe8ff|f2f7ff|f3f8ff|f5f9ff)\\b/i,
      file
    );
  }
});

test('advanced service status uses one IPC snapshot and polls only while visible', () => {
  const app = read('ui/app.js');
  assert.match(app, /if \(tabId === 'tab-advanced'\) void refreshAdvancedStatus\(\)/);
  assert.match(app, /if \(!document\.hidden && state\.currentTab === 'tab-advanced'\)\s*\{\s*void refreshAdvancedStatus\(\)/);
  assert.match(app, /function refreshAdvancedStatus\(\)\s*\{\s*return protectionController\.refreshAdvancedStatus\(\);/);
  assert.match(protectionController, /async function refreshAdvancedStatus\(\)[\s\S]*?invoke\('service_status'\)/);
  assert.doesNotMatch(app, /async function refreshKillSwitchStatus\(/);
  assert.doesNotMatch(app, /async function refreshServiceStatus\(/);
  assert.match(app, /\}, 15_000\)/);
  assert.doesNotMatch(app, /invoke\('service_status'\)/);
});

test('stylesheet declarations stay valid after the palette migration', () => {
  for (const file of ['ui/styles/tokens.css', 'ui/styles.css', 'ui/mobile-parity.css', 'ui/desktop-layout.css']) {
    const sheet = readFileSync(new URL('../' + file, import.meta.url), 'utf8');
    // A colour token followed by a bare alpha (e.g. `#031326, 0.65)`) is not a
    // valid CSS colour and silently drops the whole declaration.
    assert.doesNotMatch(sheet, /#[0-9a-fA-F]{6},\s*[0-9.]+\)/, file);
    assert.equal((sheet.match(/\{/g) || []).length, (sheet.match(/\}/g) || []).length, file);
    assert.doesNotMatch(sheet, /rgba\(\s*(?:28,\s*53,\s*102|12,\s*26,\s*51|10,\s*22,\s*50|14,\s*31,\s*69|88,\s*122,\s*178|66,\s*245,\s*155|18,\s*42,\s*86|20,\s*40,\s*78)\s*,/i, file);
    assert.doesNotMatch(sheet, /\b(?:#030a1c|#0a1632|#0e1f45|#11254e|#07122b|#061028|#19315c|#1c3566|#14284e|#275494|#224178|#0077ff|#2ee9b8|#00d8ff|#42f59b|#031326|#f0f6ff|#9eb4d4|#6d86ab|#b3d5ee|#0e2046|#2b4d82|#1a2b4c|#243a63|#0a1836|#8fa2bf|#cfe1f7|#ffd9dc|#ff9aa1|#c9e7ee|#152b55|#3b6cb5|#0c2a33|#07122a|#040c1e|#030a1a|#f2f7ff|#2aa9ea|#b5c6df|#16294c|#f6faff|#1d3359|#1b3664|#0c1d40|#10244a)\b/i, file);
  }
});
