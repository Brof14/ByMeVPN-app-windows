import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { readServiceSource } from './helpers/service-source.mjs';
import { readFrontendSource } from './helpers/frontend-source.mjs';

const read = (path) => readFileSync(new URL('../' + path, import.meta.url), 'utf8');

test('Tauri bundles the entire VPN runtime at its canonical installed location', () => {
  const config = JSON.parse(read('src-tauri/tauri.conf.json'));
  assert.deepEqual(config.bundle.resources, {
    '../vendor/runtime/windows-x64/': 'vendor/runtime/windows-x64/',
    // The privileged service ships next to the app and is registered by the
    // NSIS hooks; without it the kill switch has no implementation.
    '../service-bin/': 'service/'
  });
  assert.deepEqual(config.bundle.targets, ['nsis']);
});

test('the service publishes the bundled engine into its own protected directory', () => {
  const installer = read('service/src/tunnel/install.rs');
  const hooks = read('src-tauri/windows/installer-hooks.nsh');
  const host = read('service/src/host.rs');
  // The installer names the bundled runtime; the service verifies the hashes
  // and republishes the files where only SYSTEM and administrators may write.
  assert.match(hooks, /--engine "\$INSTDIR\\vendor\\runtime\\windows-x64"/);
  assert.match(installer, /pub fn engine_dir/);
  assert.match(installer, /integrity::verify_engine_dir/);
  assert.match(installer, /harden_directory/);
  assert.match(host, /install_engine/);
  // The client itself no longer looks for an Xray executable at all.
  assert.doesNotMatch(readServiceSource(), /xray\.exe/);
});

test('NSIS installer smoke test checks installed runtime and uninstall', () => {
  const script = read('scripts/smoke-nsis.ps1');
  assert.match(script, /ByMeVPN_\$\(\$config\.version\)_x64-setup\.exe/);
  assert.match(script, /Split-Path -Parent \$executables\[0\]\.FullName/);
  assert.match(script, /Join-Path \$installedRoot "vendor\/runtime\/windows-x64"/);
  assert.match(script, /Get-FileHash -LiteralPath \$installed/);
  assert.match(script, /Get-FileHash -LiteralPath \$source/);
  assert.match(script, /uninstall\.exe/);
  assert.match(script, /\/S/);
  for (const name of ['xray.exe', 'wintun.dll', 'geoip.dat', 'geosite.dat']) {
    assert.ok(script.includes('"' + name + '"'), 'missing check for ' + name);
  }
});

test('CI and release package only the NSIS installer and checksum', () => {
  const ci = read('.github/workflows/ci.yml');
  const release = read('.github/workflows/release.yml');
  assert.match(ci, /\.\/scripts\/smoke-nsis\.ps1/);
  assert.match(ci, /ParseFile\(\(Resolve-Path scripts\/package-installers\.ps1\)/);
  assert.match(release, /\.\/scripts\/smoke-nsis\.ps1/);
  assert.match(ci, /dist\/\*\.exe/);
  assert.match(release, /dist\/\*\.exe/);
  assert.doesNotMatch(ci, /dist\/\*\.msi|package-installers\.ps1[\s\S]{0,400}\.msi/);
  assert.doesNotMatch(release, /\.msi|ByMeVPN-portable-win-x64\.zip/);
  assert.match(ci, /node --test tests\/\*\.test\.mjs/);
});

test('packaging refuses to delete or overwrite a non-empty destination', () => {
  const script = read('scripts/package-installers.ps1');
  assert.match(script, /ByMeVPN_\$\(\$config\.version\)_x64-setup\.exe/);
  assert.match(script, /BYMEVPN_DIST_DIR/);
  assert.match(script, /Refusing to overwrite non-empty output directory/);
  assert.doesNotMatch(script, /Remove-Item\s+\$dist\s+-Recurse/);
});
