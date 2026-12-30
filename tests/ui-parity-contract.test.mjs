import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';
import { appVmModules, loadAppVmSource } from './app-vm-source.mjs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const js = read('ui/app.js');
const localization = read('ui/core/localization.mjs');
const subscriptionPresentation = read('ui/features/subscriptions/presentation.mjs');
const runtimeJs = loadAppVmSource();
const html = read('ui/index.html');
const css = read('ui/styles.css');

test('home navigation and visual tokens match current Android V2 baseline', () => {
  assert.match(localization, /nav_connection: 'Главная'/);
  assert.match(localization, /nav_connection: 'Home'/);
  for (const token of ['#0a0f16', '#121c26', '#3ac7a8', '#49bfcc', '#65d7ae']) {
    assert.ok(css.toLowerCase().includes(token), 'Android V2 token missing: ' + token);
  }
  for (const staleToken of ['#030a1a', '#040c1e', '#07122a', '#0a1836', '#0c1d40', '#0e2046', '#1a2b4c', '#2b4d82']) {
    assert.ok(!css.toLowerCase().includes(staleToken), 'legacy color remains in base stylesheet: ' + staleToken);
  }
  assert.match(css, /assets\/byme-logo\.png/);
  assert.match(css, /Roboto-Variable\.ttf/);
  assert.match(css, /--font-family:\s*"ByMe Roboto"/);
});

test('unknown or unavailable entitlement never renders active VPN controls', () => {
  assert.match(js, /const accessUnknown = !sub \|\| sub\.status === 'unknown'/);
  assert.match(js, /const hasPlan = sub && \['active', 'trial', 'grace'\]\.includes\(sub\.status\)/);
  assert.match(js, /else if \(showNoPlan\) \{/);
  assert.match(js, /noPlanBox\?\.classList\.remove\('hidden'\)/);
  assert.match(subscriptionPresentation, /Retry to refresh your account details/);
  assert.match(js, /ring\?\.setAttribute\('aria-disabled', String\(accessUnknown && !isConn\)\)/);
  // A connect attempt must stay pressable so the user can cancel it.
  assert.match(js, /ring\.disabled = \(state\.connectionBusy && !cancelable\) \|\| \(accessUnknown && !isConn\)/);
  assert.match(js, /invoke\('vpn_cancel_connect'\)/);
  assert.match(js, /void refreshAccountSnapshot\(true\)/);
  assert.doesNotMatch(js, /'active', 'trial', 'grace', 'unknown'\]\.includes\(sub\.status\)/);
});

test('all clickable non-button cards are keyboard-operable', () => {
  const ids = [
    'btn-acc-open-devices', 'btn-open-server-picker', 'btn-active-location-pill',
    'row-server-info', 'btn-open-manage-pricing',
    'tile-privacy-policy', 'tile-terms-of-use'
  ];
  for (const id of ids) {
    const tag = html.match(new RegExp('<div[^>]*id="' + id + '"[^>]*>'));
    assert.ok(tag, 'Missing card ' + id);
    assert.match(tag[0], /role="button"/);
    assert.match(tag[0], /tabindex="0"/);
  }
  assert.match(html, /<button[^>]*id="card-support-email"[^>]*>/);
  assert.doesNotMatch(html, /id="card-support-faq"/);
  assert.doesNotMatch(html, /id="card-support-channel"/);
  assert.match(js, /element\.click\(\)/);
});

test('no invented German server or unsupported no-advertising promise on the home screen', () => {
  assert.match(html, /id="home-server-country">Автоматически/);
  assert.doesNotMatch(html, /id="home-server-country">Германия/);
  assert.doesNotMatch(html, /<span>Без рекламы<\/span>/);
});

test('automatic selection shows the server actually assigned by the backend', () => {
  const context = createContext({
    __bymeModules: appVmModules,
    document: {
      documentElement: { lang: 'ru' },
      getElementById: () => null,
      querySelector: () => null,
      querySelectorAll: () => [],
      addEventListener() {}
    },
    window: {},
    navigator: { language: 'ru-RU' },
    console,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval
  });
  runInContext(runtimeJs, context);
  runInContext("state.vpnConnected = true; state.selectedServer.code = 'auto'; state.metrics.server_name = 'deGermany';", context);
  assert.equal(runInContext('automaticServerSubtitle()', context), 'Выбран сервер: deGermany');
  runInContext("state.settings.language = 'en';", context);
  assert.equal(runInContext('automaticServerSubtitle()', context), 'Selected server: deGermany');
  runInContext('state.vpnConnected = false;', context);
  runInContext("state.autoSelectedServer = {name:'Germany',ping:18};", context);
  assert.equal(runInContext('automaticServerSubtitle()', context), 'Selected server: Germany · 18 ms');
  runInContext('state.autoSelectedServer = null;', context);
  assert.equal(runInContext('automaticServerSubtitle()', context), 'We will choose a server');
});
