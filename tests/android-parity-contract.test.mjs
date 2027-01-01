import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');

test('auto-reconnect controller loads before the app module', () => {
  const html = read('ui/index.html');
  const reconnect = html.indexOf('<script src="./features/vpn/auto-reconnect.js"></script>');
  const app = html.indexOf('<script type="module" src="./app.js"></script>');
  assert.ok(reconnect >= 0, 'auto-reconnect controller is included');
  assert.ok(app >= 0, 'app module is included');
  assert.ok(reconnect < app, 'controller exists before app initialises');
});

test('Windows theme uses the current Android palette tokens', () => {
  const css = read('ui/styles/tokens.css');
  for (const token of [
    '--bg-deep: #0A0F16',
    '--bg-surface: #121C26',
    '--bg-card-hover: #17242F',
    '--bg-elevated: #1D2A35',
    '--bg-input: #1A2631',
    '--brand-blue: #1989C5',
    '--neon-green: #3AC7A8',
    '--neon-cyan: #49BFCC',
    '--mint-bright: #65D7AE',
    '--text-primary: #F3F5F7',
    '--text-secondary: #A8B2BC'
  ]) {
    assert.ok(css.includes(token), 'missing Android design token: ' + token);
  }
});

test('Windows direct routing includes Android financial-service domains', () => {
  const config = read('service/src/tunnel/config.rs');
  for (const domain of [
    'domain:sberbank.com',
    'domain:tinkoff.com',
    'domain:tbank.tech',
    'domain:vtb.com',
    'domain:alfabank.com',
    'domain:moex.com',
    'domain:spbexchange.com'
  ]) {
    assert.ok(config.includes(domain), 'missing direct route: ' + domain);
  }
});

test('GeoIP and GeoSite are pinned to Android routing-data release and verified by the service', () => {
  const pins = read('service/src/tunnel/pins.rs');
  const integrity = read('service/src/tunnel/integrity.rs');
  const runtime = read('scripts/setup-runtime.ps1');
  assert.ok(pins.includes('ROUTING_DATA_RELEASE: &str = "202612290344"'));
  assert.ok(pins.includes('GEOIP_SHA256: &str = "ee2eef2e340ee28729eb2a81929e20fc4662a98151f893f1a04bf4b275606ffc"'));
  assert.ok(pins.includes('GEOSITE_SHA256: &str = "ec84273c9e8512618f0d0afd3b582034b35748b64d903990ba48eb7e9af694dd"'));
  assert.ok(integrity.includes('verify_pinned_file(&directory.join(GEOIP_FILE), GEOIP_SHA256)'));
  assert.ok(integrity.includes('verify_pinned_file(&directory.join(GEOSITE_FILE), GEOSITE_SHA256)'));
  assert.ok(runtime.includes('Loyalsoldier/v2ray-rules-dat'));
});

test('Kill Switch and auto-reconnect preferences are validated as booleans', () => {
  const settings = read('src-tauri/src/settings.rs');
  assert.ok(settings.includes('"autoReconnect" | "backgroundUpdates"'));
  assert.ok(settings.includes('assert!(validate_setting("killSwitch", &json!(true)).is_ok());'));
  assert.ok(settings.includes('"autoReconnect": true'));
});
