import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';
import { readServiceSource } from './helpers/service-source.mjs';
import { readFrontendSource } from './helpers/frontend-source.mjs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const js = readFrontendSource();
const css = read('ui/styles.css');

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
  runInContext(js, sandbox);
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

test('overlapping account refreshes share one native request', () => {
  assert.match(js, /const pending = accountSnapshotInFlight;/);
  assert.match(js, /if \(pending\?\.epoch === epoch\)/);
  assert.match(js, /if \(notify\) pending\.notify = true;/);
  assert.match(js, /if \(accountSnapshotInFlight === entry\) accountSnapshotInFlight = null;/);
  assert.match(js, /if \(entry\.notify\) showToast\('Данные аккаунта обновлены'\)/);
});

test('sign-in errors render beside the email field and temporary session failures keep saved credentials', () => {
  const html = read('ui/index.html');
  assert.ok(js.includes("function setFieldError(errorId, message, inputId = '')"));
  assert.ok(js.includes("function validEmailFormat(email)"));
  assert.ok(js.includes("function isDefinitiveSessionExpiry(error)"));
  assert.ok(js.includes("document.getElementById('auth-session-recovery')?.classList.remove('hidden')"));
  assert.ok(js.includes('Сохранённые данные входа не удалены.'));
  assert.ok(html.includes('id="auth-session-recovery"'));
  assert.ok(html.includes('id="btn-retry-session"'));
  assert.ok(html.includes('id="btn-session-recovery-disconnect"'));
  assert.ok(js.includes("if (!state.user && state.vpnConnected)"));
  assert.ok(js.includes("The VPN remains active independently of account verification."));
  const views = read('ui/app/04-views.js');
  assert.ok(views.includes("['tun_no_traffic', 'server_unreachable'].includes(proof)"));
  assert.ok(views.includes('The VPN is connected, but the server is not responding.'));
});
 
test('Windows email sign-in and registration use passwordless OTP only', () => {
  const service = readServiceSource();
  const native = read('src-tauri/src/main.rs');
  const html = read('ui/index.html');
  assert.ok(service.includes('pub async fn auth_request_email_code'));
  assert.ok(service.includes('pub async fn auth_verify_email_code'));
  assert.ok(service.includes('pub async fn auth_resend_email_code'));
  assert.ok(!service.includes('pub async fn auth_login('));
  assert.ok(!service.includes('pub async fn auth_register('));
  assert.ok(!service.includes('pub async fn auth_request_password_reset'));
  assert.ok(native.includes('service::auth_request_email_code'));
  assert.ok(native.includes('service::auth_verify_email_code'));
  assert.ok(native.includes('service::auth_resend_email_code'));
  assert.ok(!native.includes('service::auth_login'));
  assert.ok(!native.includes('service::auth_register'));
  assert.ok(js.includes("invoke('auth_request_email_code', { email }"));
  assert.ok(js.includes("invoke('auth_verify_email_code', { email, code }"));
  assert.ok(js.includes("invoke('auth_resend_email_code', { email: pendingEmailAuth }"));
  assert.ok(html.includes('id="email-code-panel"'));
  assert.ok(html.includes('autocomplete="one-time-code"'));
  assert.ok(html.includes('maxlength="6"'));
  assert.ok(!html.includes('type="password"'));
  assert.ok(!html.includes('btn-reset-password'));
  assert.ok(!html.includes('btn-account-password-reset'));
  assert.ok(!html.includes('modal-password-reset'));
  assert.ok(!js.includes('auth_request_password_reset'));
  assert.ok(!js.includes('handlePasswordReset'));
  assert.ok(!js.includes('handleAccountPasswordReset'));
  assert.ok(!js.includes('btn-password-toggle'));
});

test('OTP screen styling and input feedback are present', () => {
  assert.ok(css.includes('.field-icon'));
  assert.ok(css.includes('.auth-form-error'));
  assert.ok(css.includes('#email-verification-code'));
  assert.ok(css.includes('letter-spacing: 0.34em'));
});

test('stylesheet declarations stay valid after the palette migration', () => {
  for (const file of ['ui/styles.css', 'ui/mobile-parity.css', 'ui/desktop-layout.css']) {
    const sheet = readFileSync(new URL('../' + file, import.meta.url), 'utf8');
    // A colour token followed by a bare alpha (e.g. `#031326, 0.65)`) is not a
    // valid CSS colour and silently drops the whole declaration.
    assert.doesNotMatch(sheet, /#[0-9a-fA-F]{6},\s*[0-9.]+\)/, file);
    assert.equal((sheet.match(/\{/g) || []).length, (sheet.match(/\}/g) || []).length, file);
    assert.doesNotMatch(sheet, /\b(?:#69d3bc|#69c8d8|#090f1d|#121c2b)\b/i, file);
  }
});
