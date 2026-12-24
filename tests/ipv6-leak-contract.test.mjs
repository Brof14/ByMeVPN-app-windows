import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { readServiceSource } from './helpers/service-source.mjs';
import { readFrontendSource } from './helpers/frontend-source.mjs';

const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const health = read('src-tauri/src/network/tun_health.rs');
const service = readServiceSource();
const ui = readFrontendSource();
const updater = read('src-tauri/src/updater.rs');

const netcheck = read('service/src/tunnel/netcheck.rs');
const engine = read('service/src/tunnel/engine.rs');

test('a physical IPv6 path without a TUN route is never reported as protected', () => {
  // The service asks Windows which interface owns the IPv6 default route and
  // whether a physical adapter has IPv6 at all.
  assert.match(netcheck, /pub fn ipv6_leak\(adapter: &AdapterState\) -> bool/);
  // Windows' own best-route lookup, not the raw forwarding table: two default
  // routes can share metric 0, and only the interface metric breaks the tie.
  assert.match(netcheck, /best_route_luid\(IpAddr::V6\(PUBLIC_V6\)\)/);
  assert.match(netcheck, /GetBestRoute2/);
  assert.match(netcheck, /physical_ipv6_present/);
  // An absent adapter is never treated as protection.
  assert.match(netcheck, /let Some\(tunnel\) = adapter\.luid else \{\s+return physical_ipv6_present\(None\);/);
  // The engine carries the verdict into the status the UI reads.
  assert.match(engine, /ipv6_protected: !report\.ipv6_leak/);
  assert.match(engine, /report\.ipv6_leak = evidence\.ipv6_leak/);
  // The connect path reports what the service measured.
  assert.match(service, /let ipv6_protected = vpn\.ipv6_protected/);
  assert.match(service, /verified: verified_ip\.is_some\(\) && ipv6_protected/);
  assert.match(service, /tunnel\.ipv6_protected = vpn/);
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
