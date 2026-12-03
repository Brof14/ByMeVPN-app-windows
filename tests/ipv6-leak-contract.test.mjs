import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const health = read('src-tauri/src/tun_health.rs');
const service = read('src-tauri/src/service.rs');
const ui = read('ui/app.js');
const updater = read('src-tauri/src/updater.rs');

test('a physical IPv6 path without a TUN route is never reported as protected', () => {
  // The Windows inspector must distinguish a real IPv6 path from a
  // link-local-only adapter, and must combine it with the TUN route.
  assert.match(health, /physical_ipv6/);
  assert.match(health, /ipv6_leak/);
  assert.match(health, /PrefixOrigin -eq 'RouterAdvertisement'/);
  assert.match(health, /PrefixOrigin -eq 'Dhcp'/);
  assert.match(health, /pub fn ipv6_unprotected\(&self\) -> bool/);
  // An unknown physical state is not proof either.
  assert.match(health, /self\.physical_ipv6 != Some\(false\)/);
  // Diagnostics must require IPv6 protection too.
  assert.match(health, /&& !routes\.ipv6_unprotected\(\)/);
  // The connect path and status poll carry the verdict into the UI.
  assert.match(service, /let ipv6_protected = !routes\.ipv6_unprotected\(\)/);
  assert.match(service, /verified: verified_ip\.is_some\(\) && ipv6_protected/);
  assert.match(service, /active\.ipv6_protected = ipv6_protected/);
  assert.match(service, /let ipv6_protected = !routes\.ipv6_unprotected\(\)/);
  assert.match(service, /"ipv6_protected": ipv6_protected/);
  // The window explains the state instead of leaving a silent gap.
  assert.match(ui, /IPv6 может идти мимо VPN/);
  assert.match(ui, /нет IPv6 — утечки нет/);
});

test('database and session metrics expose the IPv6 verdict', () => {
  assert.match(service, /pub ipv6_protected: bool/);
  assert.match(service, /ipv6_protected: true,/);
});

test('update downloads are restricted to GitHub HTTPS hosts', () => {
  assert.match(updater, /fn trusted_asset_url\(/);
  assert.match(updater, /"github\.com"/);
  assert.match(updater, /"objects\.githubusercontent\.com"/);
  assert.match(updater, /"release-assets\.githubusercontent\.com"/);
  // Every redirect hop is checked, not only the URL the release record names.
  assert.match(updater, /if !self\.trusted\(&next\) \{/);
  assert.match(updater, /reqwest::redirect::Policy::none\(\)/);
  assert.match(updater, /if !trusted_asset_url\(&installer_url\) \|\| !trusted_asset_url\(&checksums_url\)/);
  assert.match(updater, /if actual != expected \{/);
});
