import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const js = read('ui/app.js');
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

test('sign-in errors render beside the email field and recovery remains available for sessions', () => {
  assert.match(js, /function setFieldError\\(errorId, message, inputId = ''\\)/);
  assert.match(js, /setFieldError\\('login-auth-error', message\\)/);
  assert.match(js, /setFieldError\\('register-auth-error', message\\)/);
  assert.match(js, /function validEmailFormat\\(email\\)/);
  assert.match(js, /recovery\\?\\.classList\\.toggle\\('hidden', !restoreFailed\\)/);
  assert.doesNotMatch(js, /btn\\.textContent = visible \\? '🙈' : '👁'/);
});

test('Windows email sign-in and registration use passwordless OTP only', () => {
  const service = read('src-tauri/src/service.rs');
  const native = read('src-tauri/src/main.rs');
  const html = read('ui/index.html');
  assert.match(service, /pub async fn auth_request_email_code/);
  assert.match(service, /pub async fn auth_verify_email_code/);
  assert.match(service, /pub async fn auth_resend_email_code/);
  assert.doesNotMatch(service, /pub async fn auth_login\\(/);
  assert.doesNotMatch(service, /pub async fn auth_register\\(/);
  assert.doesNotMatch(service, /pub async fn auth_request_password_reset/);
  assert.match(native, /service::auth_request_email_code/);
  assert.match(native, /service::auth_verify_email_code/);
  assert.match(native, /service::auth_resend_email_code/);
  assert.doesNotMatch(native, /service::auth_login|service::auth_register|auth_request_password_reset/);
  assert.match(js, /invoke\\('auth_request_email_code', \\{ email \\}\\)/);
  assert.match(js, /invoke\\('auth_verify_email_code', \\{ email, code \\}\\)/);
  assert.match(js, /invoke\\('auth_resend_email_code', \\{ email: pendingEmailAuth \\}\\)/);
  assert.match(html, /id="email-code-panel" class="auth-email-code-panel hidden"/);
  assert.match(html, /autocomplete="one-time-code"/);
  assert.match(html, /maxlength="6"/);
  assert.doesNotMatch(html, /type="password"|btn-reset-password|btn-account-password-reset|modal-password-reset/i);
  assert.doesNotMatch(js, /auth_request_password_reset|handlePasswordReset|handleAccountPasswordReset|btn-password-toggle/);
});

test('auth field icons and OTP feedback styles are bounded', () => {
  assert.match(css, /\\.field-icon\\s*\\{[^}]*width:\\s*18px/s);
  assert.match(css, /\\.auth-form-error\\s*\\{[^}]*border-radius:\\s*10px/s);
  assert.match(css, /\\.auth-field-error,\\s*\\n\\.auth-form-error\\s*\\{[^}]*color:\\s*#ff8f96/s);
  assert.match(css, /#email-verification-code[\\s\\S]*letter-spacing:\\s*0\\.34em/);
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
