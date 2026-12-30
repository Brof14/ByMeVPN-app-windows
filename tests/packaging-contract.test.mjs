import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const read = (path) => readFileSync(new URL('../' + path, import.meta.url), 'utf8');

test('the installer payload carries the whole VPN runtime', () => {
  const config = JSON.parse(read('src-tauri/tauri.conf.json'));
  // The custom installer owns the package; Tauri only builds the application.
  assert.equal(config.bundle.active, false);
  assert.deepEqual(config.bundle.targets, []);
  const script = read('scripts/build-setup.ps1');
  assert.match(script, /'ByMeVPN\.exe'/);
  assert.match(script, /'service\/ByMeVPNService\.exe'/);
  assert.match(script, /'vendor\/runtime\/windows-x64'/);
  for (const name of ['xray.exe', 'wintun.dll', 'geoip.dat', 'geosite.dat']) {
    assert.ok(script.includes("'" + name + "'"), `build-setup.ps1 must require ${name}`);
  }
});

test('the payload is appended to the executable with a verified footer', () => {
  const script = read('scripts/build-setup.ps1');
  const payload = read('setup/src/payload.rs');
  assert.match(script, /BYMEVPN-PAYLOAD1/);
  assert.match(script, /ComputeHash\(\$archive\)/);
  assert.match(script, /GetBytes\(\[uint64\]\$image\.Length\)/);
  assert.match(script, /GetBytes\(\[uint64\]\$archive\.Length\)/);
  assert.match(script, /\$footer\.Count -ne 80/);
  assert.match(payload, /pub const FOOTER_LEN: u64 = 16 \+ 8 \+ 8 \+ 32 \+ 16;/);
  // The digest of the archive is checked before a single file is written.
  assert.match(payload, /if hasher\.finalize\(\)\.as_slice\(\) != self\.digest \{/);
  // An entry that would escape the installation folder is refused.
  assert.match(payload, /fn safe_entry\(name: &Path\) -> Result<PathBuf, String>/);
});

test('the service publishes the bundled engine into its own protected directory', () => {
  const installer = read('service/src/tunnel/install.rs');
  const host = read('service/src/host.rs');
  // The installer names the bundled runtime; the service verifies the hashes
  // and republishes the files where only SYSTEM and administrators may write.
  assert.match(read('setup/src/install.rs'), /const ENGINE_DIR: &str = "vendor\/runtime\/windows-x64";/);
  assert.match(installer, /pub fn engine_dir/);
  assert.match(installer, /integrity::verify_engine_dir/);
  assert.match(installer, /harden_directory/);
  assert.match(host, /install_engine/);
  // The client itself no longer looks for an Xray executable at all.
  assert.doesNotMatch(read('src-tauri/src/service.rs'), /xray\.exe/);
});

test('the installer smoke test checks files, service, record and uninstall', () => {
  const script = read('scripts/smoke-setup.ps1');
  assert.match(script, /ByMeVPN_\$\{version\}_x64-setup\.exe/);
  assert.match(script, /--silent --dir `"\$installRoot`" --no-launch/);
  assert.match(script, /'Uninstall\.exe'/);
  assert.match(script, /--uninstall', '--silent'/);
  assert.match(script, /Uninstall\\ByMeVPN/);
  assert.match(script, /sc\.exe query ByMeVPNService/);
  assert.match(script, /Get-FileHash -LiteralPath \$installed/);
  assert.match(script, /Get-FileHash -LiteralPath \(Join-Path \$runtimeSource \$name\)/);
  assert.match(script, /\.setup-staging/);
  for (const name of ['xray.exe', 'wintun.dll', 'geoip.dat', 'geosite.dat']) {
    assert.ok(script.includes("'" + name + "'") || script.includes('"' + name + '"'), 'missing check for ' + name);
  }
});

test('CI and release package only the one installer and checksum', () => {
  const ci = read('.github/workflows/ci.yml');
  const release = read('.github/workflows/release.yml');
  assert.match(ci, /\.\/scripts\/build-setup\.ps1/);
  assert.match(ci, /\.\/scripts\/smoke-setup\.ps1/);
  assert.match(release, /\.\/scripts\/build-setup\.ps1/);
  assert.match(release, /\.\/scripts\/smoke-setup\.ps1/);
  assert.match(ci, /tauri-apps\/cli@2 build --no-bundle/);
  assert.match(release, /tauri-apps\/cli@2 build --no-bundle/);
  assert.match(ci, /dist\/\*\.exe/);
  assert.match(release, /dist\/\*\.exe/);
  assert.doesNotMatch(ci, /dist\/\*\.msi|nsis/i);
  assert.doesNotMatch(release, /\.msi|ByMeVPN-portable-win-x64\.zip/);
  assert.match(ci, /node --test tests\/\*\.test\.mjs/);
});

test('release signs GUI and service before embedding them and signs the final installer before checksums', () => {
  const workflow = read('.github/workflows/release.yml');
  const signer = read('scripts/sign-binaries.ps1');
  const payloadSign = workflow.indexOf('scripts/sign-binaries.ps1 -Phase Payload');
  const buildSetup = workflow.indexOf('./scripts/build-setup.ps1');
  const installerSign = workflow.indexOf('scripts/sign-binaries.ps1 -Phase Installer');
  const smoke = workflow.indexOf('./scripts/smoke-setup.ps1');
  const packageStep = workflow.indexOf('./scripts/package-installers.ps1');
  assert.ok(payloadSign >= 0 && payloadSign < buildSetup);
  assert.ok(buildSetup < installerSign && installerSign < smoke && smoke < packageStep);
  assert.match(signer, /ValidateSet\('Payload', 'Installer', 'All'\)/);
  assert.match(signer, /service-bin\/ByMeVPNService\.exe/);
  assert.match(signer, /src-tauri\/target\/release\/bundle\/setup/);
  assert.match(signer, /Get-AuthenticodeSignature/);
  assert.match(signer, /Status -ne 'Valid'/);
});

test('installer smoke verifies Authenticode on the installer, GUI and service when signing is configured', () => {
  const script = read('scripts/smoke-setup.ps1');
  assert.match(script, /\$signatureRequired = -not \[string\]::IsNullOrWhiteSpace\(\$env:WINDOWS_CERTIFICATE_BASE64\)/);
  assert.match(script, /function Assert-AuthenticodeSignature/);
  assert.match(script, /if \(\$signatureRequired\) \{ Assert-AuthenticodeSignature \$installer \}/);
  assert.match(script, /Assert-AuthenticodeSignature \$app/);
  assert.match(script, /Assert-AuthenticodeSignature \$service/);
});

test('packaging refuses to delete or overwrite a non-empty destination', () => {
  const script = read('scripts/package-installers.ps1');
  assert.match(script, /ByMeVPN_\$\(\$config\.version\)_x64-setup\.exe/);
  assert.match(script, /src-tauri\/target\/release\/bundle\/setup/);
  assert.match(script, /BYMEVPN_DIST_DIR/);
  assert.match(script, /Refusing to overwrite non-empty output directory/);
  assert.doesNotMatch(script, /Remove-Item\s+\$dist\s+-Recurse/);
});
