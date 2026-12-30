import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = name => readFileSync(new URL('../'+name,import.meta.url),'utf8');
const html = read('ui/index.html');
const desktop = read('ui/desktop-layout.css');
const mobile = read('ui/mobile-parity.css');
const winter = read('ui/winter.css');
const app = read('ui/app.js');
const i18n = read('ui/core/i18n.js');

test('Windows keeps the Android mobile shell and adapts Home only on wide desktop windows', () => {
  assert.match(html, /<link rel="stylesheet" href="\.\/desktop-layout\.css">/);
  assert.ok(html.indexOf('mobile-parity.css') < html.indexOf('desktop-layout.css'));
  // The mobile layout remains the baseline. A dedicated 900px breakpoint
  // uses available desktop width without changing the app's navigation model.
  assert.doesNotMatch(desktop, /@media\s*\(\s*min-width:\s*760px\s*\)/);
  assert.match(desktop, /@media \(min-width: 900px\)\s*\{[\s\S]*?\.app-shell-layout #tab-home\.active\s*\{[\s\S]*?grid-template-columns:/);
  assert.match(mobile, /\.app-shell-layout \.sidebar-nav\s*\{[^}]*max-width:\s*560px/s);
  assert.match(mobile, /\.app-shell-layout \.sidebar-nav\s*\{[^}]*grid-template-columns:\s*repeat\(3/s);
  assert.match(mobile, /\.app-shell-layout \.app-main-frame\s*\{[^}]*height:\s*calc\(100% - 72px\)/s);
  assert.match(mobile, /\.app-shell-layout #tab-home\.active\s*\{[^}]*height:\s*100%/s);
  assert.match(mobile, /\.app-shell-layout #tab-home\.active\s*\{[^}]*overflow:\s*hidden/s);
  assert.match(mobile, /\.app-shell-layout \.app-tab-pages:has\(#tab-home\.active\)\s*\{\s*overflow:\s*hidden/s);
});

test('inactive tabs never leak under Home', () => {
  assert.match(winter, /\.tab-content:not\(\.active\)\s*\{\s*display:\s*none\s*!important/s);
  assert.match(winter, /#tab-whitelist\.active\s*\{\s*display:\s*flex/s);
});

test('whitelist payment page can be opened', () => {
  assert.match(html, /id="btn-whitelist-open-payment"/);
  assert.match(app, /openWhitelistPaymentPage/);
  assert.match(i18n, /whitelist_open_payment/);
});

test('desktop-only styles do not move Android snackbars into the titlebar area', () => {
  assert.doesNotMatch(desktop, /\.toast-popup\s*\{[^}]*top:\s*\d+px/s);
  assert.doesNotMatch(desktop, /\.toast-popup\s*\{[^}]*bottom:\s*auto/s);
});

test('a status verification failure is shown as persistent inline warning, not repeated toast', () => {
  assert.match(html, /id="home-verification-notice"/);
  assert.match(app, /home-verification-notice/);
  assert.doesNotMatch(app,/showToast\(state\.vpnVerified\s*\?/);
});

test('sign-in stays one centered Android-style column at every desktop size', () => {
  assert.match(desktop, /#view-auth\.auth-view\s*\{[^}]*flex-direction:\s*column/s);
  assert.match(desktop, /#view-auth\.auth-view\s*\{[^}]*align-items:\s*center/s);
  assert.match(desktop, /#view-auth\.auth-view\s*\{[^}]*justify-content:\s*safe\s+center/s);
  assert.match(desktop, /#view-auth\s+\.auth-card-side\s*\{[^}]*max-width:\s*460px/s);
  assert.doesNotMatch(desktop, /#view-auth\.auth-view\s*\{[^}]*grid-template-columns/s);
});

test('no-plan shield keeps the Android 130dp compact and 210dp full-size rules', () => {
  assert.match(mobile, /#tab-home \.no-plan-shield-circle\s*\{[^}]*width:\s*clamp\(130px,\s*30dvh,\s*210px\)/s);
  assert.match(mobile, /@media\s*\(max-height:\s*600px\)[\s\S]*?\.no-plan-shield-circle\s*\{\s*width:\s*130px;\s*height:\s*130px/s);
});


test('auto-reconnect is a primary connection setting rather than an advanced Windows option', () => {
  const html = read('ui/index.html');
  const i18n = read('ui/core/i18n.js');
  const settings = html.split('id="tab-settings"')[1].split('id="tab-devices"')[0];
  const advanced = html.split('id="tab-advanced"')[1].split('id="tab-split-tunnel"')[0];
  assert.match(settings, /id="set-auto-reconnect"/);
  assert.doesNotMatch(advanced, /id="set-auto-reconnect"/);
  assert.match(i18n, /autoconnect_title: 'Автоподключение при входе'/);
});

test('desktop home uses an Android-aligned two-column hierarchy and collapses for compact windows', () => {
  const desktop = read('ui/desktop-layout.css');
  assert.match(desktop, /#tab-home \.home-state-box:not\(\.hidden\)\s*\{[\s\S]*?grid-column:\s*1/);
  assert.match(desktop, /\.app-shell-layout #tab-home \.mobile-home-dock\s*\{[\s\S]*?grid-column:\s*2/);
  assert.match(desktop, /grid-template-columns:\s*minmax\(270px, 1\.08fr\) minmax\(280px, \.92fr\)/);
  assert.match(desktop, /#tab-home \.home-santa-hat \{ display: none; \}/);
  assert.match(desktop, /@media \(min-width: 900px\) and \(max-width: 1120px\)/);
  assert.match(desktop, /@media \(min-width: 900px\) and \(max-height: 620px\)/);
});
