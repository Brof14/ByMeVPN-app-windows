import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';
import { readFrontendSource } from './helpers/frontend-source.mjs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const js = readFrontendSource();
const html = read('ui/index.html');
const css = read('ui/styles.css');

test('home navigation and visual tokens match current Android V2 baseline', () => {
  assert.match(js, /nav_connection: 'Главная'/);
  assert.match(js, /nav_connection: 'Home'/);
  for (const token of ['#030a1c', '#0a1632', '#2ee9b8', '#00d8ff', '#42f59b']) {
    assert.ok(css.toLowerCase().includes(token), 'Android V2 token missing: ' + token);
  }
  assert.match(css, /assets\/byme-connect-shield\.png/);
  assert.match(css, /Roboto-Variable\.ttf/);
  assert.match(css, /--font-family:\s*"ByMe Roboto"/);
});

test('unknown or unavailable entitlement never renders active VPN controls', () => {
  assert.match(js, /const accessUnknown = !sub \|\| sub\.status === 'unknown'/);
  assert.match(js, /const hasPlan = sub && \['active', 'trial', 'grace'\]\.includes\(sub\.status\)/);
  assert.match(js, /else if \(showNoPlan\) \{/);
  assert.match(js, /noPlanBox\?\.classList\.remove\('hidden'\)/);
  assert.match(js, /Retry to refresh your account details/);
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
    'row-server-info', 'btn-open-manage-pricing', 'tile-faq-modal', 'tile-support-telegram',
    'tile-privacy-policy', 'tile-terms-of-use'
  ];
  for (const id of ids) {
    const tag = html.match(new RegExp('<div[^>]*id="' + id + '"[^>]*>'));
    assert.ok(tag, 'Missing card ' + id);
    assert.match(tag[0], /role="button"/);
    assert.match(tag[0], /tabindex="0"/);
  }
  for (const id of ['card-support-faq', 'card-support-email']) {
    assert.match(html, new RegExp('<button[^>]*id="' + id + '"[^>]*>'));
  }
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
  runInContext(js, context);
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
