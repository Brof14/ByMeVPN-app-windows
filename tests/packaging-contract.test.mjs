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
  assert.match(script, /Copy-Item -LiteralPath \$uninstallerTemplate -Destination \(Join-Path \$payload 'Uninstall\.exe'\)/);
  assert.doesNotMatch(script, /Copy-Item -LiteralPath \$setup -Destination \(Join-Path \$payload 'Uninstall\.exe'\)/);
  assert.match(read('scripts/build-setup-template.ps1'), /Copy-Item -LiteralPath \$built -Destination \$uninstaller/);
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

test('release acceptance matrix matches the custom installer and manifest workflows', () => {
  const matrix = read('docs/RELEASE_ACCEPTANCE_MATRIX.md');
  assert.match(matrix, /custom self-extracting `\.exe` installer/);
  assert.match(matrix, /not NSIS/);
  assert.match(matrix, /not part of the main-branch preview artifact/);
  assert.doesNotMatch(matrix, /Tauri NSIS build/);
});
test('packaging refuses to delete or overwrite a non-empty destination', () => {
  const script = read('scripts/package-installers.ps1');
  assert.match(script, /ByMeVPN_\$\(\$config\.version\)_x64-setup\.exe/);
  assert.match(script, /src-tauri\/target\/release\/bundle\/setup/);
  assert.match(script, /BYMEVPN_DIST_DIR/);
  assert.match(script, /Refusing to overwrite non-empty output directory/);
  assert.doesNotMatch(script, /Remove-Item\s+\$dist\s+-Recurse/);
});

test('main-branch signing happens before payload embedding and installer signing after it', () => {
  const ci = read('.github/workflows/ci.yml');
  const release = read('.github/workflows/release.yml');
  const signer = read('scripts/sign-binaries.ps1');
  const smoke = read('scripts/smoke-setup.ps1');
  const setupBuild = ci.indexOf('name: Build installer template and standalone uninstaller');
  const releaseSetupBuild = release.indexOf('name: Build installer template and standalone uninstaller');
  const releaseCheck = release.indexOf('name: Check Authenticode signing configuration');
  const releasePayloadSign = release.indexOf('name: Sign GUI, service and standalone uninstaller payload');
  const releaseBuildSetup = release.indexOf('name: Build the ByMeVPN installer with signed payload');
  const releaseInstallerSign = release.indexOf('name: Sign the final payload-appended installer');
  assert.match(ci, /authenticode_signed: \$\{\{ steps\.signing\.outputs\.enabled \}\}/);
  const check = ci.indexOf('name: Check Authenticode signing configuration');
  const payloadSign = ci.indexOf('name: Sign GUI, service and standalone uninstaller payload');
  const buildSetup = ci.indexOf('name: Build the ByMeVPN installer with signed payload');
  const installerSign = ci.indexOf('name: Sign the final payload-appended installer');
  const smokeStep = ci.indexOf('name: Install, verify runtime hashes, service, record and uninstall');
  const packageStep = ci.indexOf('name: Package the installer and checksum only');
  assert.ok(releaseSetupBuild >= 0 && releaseSetupBuild < releaseCheck && releaseCheck < releasePayloadSign &&
    releasePayloadSign < releaseBuildSetup && releaseBuildSetup < releaseInstallerSign);
  assert.ok(setupBuild >= 0 && setupBuild < check && check >= 0 && payloadSign > check && buildSetup > payloadSign &&
    installerSign > buildSetup && smokeStep > installerSign && packageStep > smokeStep);
  assert.match(ci, /run: \.\/scripts\/sign-binaries\.ps1 -Phase Payload/);
  assert.match(ci, /run: \.\/scripts\/sign-binaries\.ps1 -Phase Installer/);
  assert.match(signer, /ValidateSet\('Payload', 'Installer'\)/);
  assert.match(signer, /\$targets = @\(\$gui, \$serviceExe, \$uninstallerExe\)/);
  assert.match(signer, /Expected exactly one completed payload-appended installer/);
  assert.match(smoke, /BYMEVPN_EXPECT_AUTHENTICODE_SIGNED/);
  assert.match(smoke, /Get-AuthenticodeSignature/);
  assert.match(smoke, /\$signatureTargets = @\(\$installer, \$app, \$service, \$uninstaller\)/);
});
test('Authenticode signing validates each phase and always removes the PFX', () => {
  const signer = read('scripts/sign-binaries.ps1');
  assert.match(signer, /ValidateSet\('Payload', 'Installer'\)/);
  assert.match(signer, /\$targets = @\(\$gui, \$serviceExe, \$uninstallerExe\)/);
  assert.match(signer, /Expected exactly one completed payload-appended installer/);
  assert.match(signer, /\$targets = @\(\$installers\[0\]\.FullName\)/);
  assert.match(signer, /Required Authenticode target is missing/);
  assert.match(signer, /\$signature\.Status -ne 'Valid' -or -not \$signature\.SignerCertificate/);
  assert.match(signer, /finally \{[\s\S]*?Remove-Item -LiteralPath \$pfx -Force/);
});
test('upgrade smoke uses the same --update handoff as the in-app updater', () => {
  const script = read('scripts/update-upgrade-smoke.ps1');
  const setup = read('setup/src/main.rs');
  assert.match(script, /handoff-request\.json/);
  assert.match(script, /parent_pid = 0/);
  assert.match(script, /--update/);
  assert.match(script, /payload_replaced/);
  assert.match(setup, /"--update"[\s\S]{0,240}options\.update/);
  assert.doesNotMatch(script, /ArgumentList @\("--silent", "--dir", \$installRoot/);
});
