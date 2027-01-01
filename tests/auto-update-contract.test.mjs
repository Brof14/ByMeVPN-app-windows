import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

// The Windows checkout uses CRLF; a pattern that spans two lines must not
// depend on which line ending the runner checked out.
const read = p =>
  readFileSync(new URL('../' + p, import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const updater = read('src-tauri/src/updater.rs');
const state = read('src-tauri/src/update_state.rs');
const main = read('src-tauri/src/main.rs');
const service = read('src-tauri/src/service.rs');
const settings = read('src-tauri/src/settings.rs');
const html = read('ui/index.html');
const app = read('ui/app.js');
const update = read('ui/features/update/controller.js');
const config = JSON.parse(read('src-tauri/tauri.conf.json'));
const setupConfig = JSON.parse(read('setup/tauri.conf.json'));
const installer = read('setup/src/install.rs');
const setupMain = read('setup/src/main.rs');
const payload = read('setup/src/payload.rs');
const buildSetup = read('scripts/build-setup.ps1');
const setupPage = read('setup-ui/index.html');

test('the download path stays private, verified and resumable', () => {
  assert.match(updater, /https:\/\/api\.github\.com\/repos\/Brof14\/ByMeVPN-app-windows\/releases\/latest/);
  assert.match(updater, /\.https_only\(true\)/);
  assert.match(updater, /Policy::none\(\)/);
  assert.match(updater, /MAX_INSTALLER_BYTES/);
  assert.match(updater, /published_digest\(/);
  assert.match(updater, /resume_from|bytes=\{resume_from\}-/);
  // A partial file is kept for the exact installer it belongs to, so an
  // interrupted download resumes instead of starting over.
  assert.match(updater, /fn remove_other_partials\(directory: &Path, keep: &str\)/);
  assert.match(updater, /let keep = format!\("\{keep\}\.part"\);/);
});

test('the window never closes before the installer owns the installation', () => {
  assert.match(updater, /fn stage_handoff\(/);
  // The downloaded installer replaces the files; the app only hands over and
  // waits for its confirmation, so a failed start leaves the app running.
  assert.match(updater, /crate::process_util::spawn_elevated\(installer, &arguments\)/);
  assert.match(updater, /"--silent --update/);
  assert.match(updater, /await_ack\(dir, &request\)\.await\?/);
  assert.match(updater, /if ack\.accepted && ack\.correlation == request\.correlation/);
  assert.match(updater, /if !crate::process_util::is_alive\(ack\.helper_pid\)/);
  // No acknowledgement means no exit: the application keeps working.
  assert.match(updater, /Stage::Handoff, "no acknowledgement"/);
  // A dismissed permission prompt is its own outcome with its own message.
  assert.match(updater, /Stage::Cancelled => "UPDATE_CANCELLED"/);
  assert.match(updater, /Вы отменили запрос прав администратора/);
  // The command exits only after the handoff resolved.
  const command = updater.split('pub async fn update_install(')[1].split(/\r?\n}\r?\n/)[0];
  assert.match(command, /let handoff = install\(&app, &version\)\.await\?;/);
  assert.match(command, /handle\.exit\(0\);/);
});

test('the installer replaces the files itself and confirms the handoff', () => {
  // The installer reads the same request the app writes, so one record
  // describes the whole handoff for both programs.
  for (const field of ['correlation', 'update_dir', 'install_dir', 'parent_pid']) {
    assert.match(setupMain, new RegExp(field + ':'), field);
  }
  assert.match(setupMain, /handoff-ack\.json/);
  assert.match(setupMain, /"accepted": true/);
  assert.match(setupMain, /"helper_pid": std::process::id\(\)/);
  assert.match(setupMain, /Some\(request\.parent_pid\)/);
  // It waits for the application before touching its files.
  assert.match(installer, /fn wait_for_application\(pid: Option<u32>\)/);
  assert.match(installer, /pub fn is_alive\(pid: u32\) -> bool/);
  // New files land in a staging folder first, so a failed unpack never leaves
  // a mixture of old and new binaries.
  assert.match(installer, /\.setup-staging/);
  assert.match(installer, /fn move_into_place\(staging: &Path, destination: &Path\)/);
  // The uninstaller is an independent signed setup executable in the ZIP.
  // Its uninstall path exits before parsing the self-extractor payload footer.
  assert.match(buildSetup, /Copy-Item -LiteralPath \$uninstallerTemplate -Destination \(Join-Path \$payload 'Uninstall\.exe'\)/);
  assert.match(installer, /let uninstaller = directory\.join\(UNINSTALLER\)/);
  assert.match(setupMain, /Uninstall mode never parses the installer's footer or embedded archive/);
  // Whatever happened, the user ends up with a running application.
  assert.match(setupMain, /install::launch\(&directory\);/);
});

test('the installer registers the service, shortcuts and Windows record', () => {
  assert.match(installer, /const UNINSTALL_KEY: &str = r"Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\ByMeVPN";/);
  assert.match(installer, /"DisplayVersion"/);
  assert.match(installer, /"QuietUninstallString"/);
  assert.match(installer, /fn install_service\(directory: &Path\) -> Result<\(\), String>/);
  assert.match(installer, /fn create_shortcuts\(directory: &Path\) -> Result<\(\), String>/);
  assert.match(installer, /pub fn uninstall\(directory: &Path, report: Report<'_>\) -> Result<\(\), String>/);
});

test('the installer has its own brand window and no standard Windows chrome', () => {
  const setupWindow = (setupConfig.app.windows || []).find(w => w.label === 'setup');
  assert.ok(setupWindow, 'the installer window is configured');
  assert.equal(setupWindow.decorations, false);
  assert.equal(setupWindow.resizable, false);
  assert.equal(setupWindow.width, 560);
  // No "Next", "Back" or "Install" page flow: one progress surface only.
  assert.match(setupPage, /id="track"/);
  assert.match(setupPage, /role="progressbar"/);
  assert.match(setupPage, /id="bar"/);
  assert.match(setupPage, /id="stage"/);
  assert.match(setupMain, /tauri::generate_handler!\[setup_state, setup_close\]/);
  // The VPN window is the only window of the installed application.
  assert.equal((config.app.windows || []).length, 1);
  assert.equal(config.app.windows[0].label, 'main');
  assert.doesNotMatch(main, /updater_helper/);
});

test('the update state survives a restart and refuses a second attempt', () => {
  assert.match(state, /pub enum Phase \{/);
  for (const phase of ['Downloading', 'Verifying', 'Handoff', 'Installing', 'VerifyingInstall', 'Launching', 'Succeeded', 'Failed', 'RolledBack']) {
    assert.match(state, new RegExp(`^    ${phase},`, 'm'), phase);
  }
  assert.match(state, /pub const STALE_AFTER_SECS: u64 = 45 \* 60;/);
  assert.match(
    state,
    /if self\.phase\.is_active\(\) && !self\.is_stale\(now\) \{\r?\n\s*return Err\(Busy::Running\);/,
  );
  assert.match(state, /pub fn recover\(state: &UpdateState, installed: &str\) -> Recovery/);
  assert.match(state, /std::fs::rename\(&temporary, &target\)/);
  // A record from before a reboot is resolved against the running version.
  assert.match(updater, /Recovery::Installed \{ version \} => \{/);
  assert.match(updater, /Recovery::Interrupted \{ \.\. \} => \{/);
  assert.match(updater, /Recovery::Unknown \{ \.\. \} => \{/);
});

test('the restarted application verifies itself before claiming success', () => {
  assert.match(updater, /pub async fn startup_recovery\(app: &AppHandle\)/);
  assert.match(updater, /async fn verify_running_install\(version: &str\) -> InstallHealth/);
  assert.match(updater, /if running_version\(\) != version \{/);
  assert.match(updater, /crate::service_health::ensure_running\(Duration::from_secs\(25\)\)/);
  assert.match(updater, /crate::vpn_engine::status\(\)\.await\.is_err\(\)/);
  assert.match(updater, /update_state::write_json\(&update_state::confirm_path\(&dir\), &confirmation\)/);
  assert.match(updater, /fn launched_after_update\(\) -> Option<String>/);
  // The native task runs at startup, before the window is used.
  assert.match(main, /crate::updater::startup_recovery\(&recovery\)\.await/);
  assert.match(main, /updater::update_status,/);
  assert.match(main, /updater::update_acknowledge,/);
});

test('an update runs inside the application, never in a second window', () => {
  // A silent update builds no window at all: the installer branches before
  // Tauri is started.
  const body = setupMain.split('fn main() {')[1].split('/// Silent update:')[0];
  assert.ok(body.indexOf('run_update(&request)') > 0, 'the update mode is handled first');
  assert.ok(body.indexOf('run_update(&request)') < body.indexOf('run_window'), 'no window for an update');
  assert.match(setupMain, /fn run_update\(request_path: &Path\) -> i32/);
  // The application shows the download and the verification in its own window.
  assert.match(html, /id="update-banner"/);
  assert.match(update, /listen\('update-progress'/);
  assert.match(update, /invoke\('update_install', \{ version: pendingUpdate\.version \}\)/);
});

test('background updates always run and have no redundant switch', () => {
  assert.match(settings, /"backgroundUpdates": true,/);
  assert.doesNotMatch(html, /id="set-background-updates"/);
  assert.doesNotMatch(html, /data-i18n="background_updates_title"/);
  assert.doesNotMatch(app, /handleSettingChange\('backgroundUpdates'/);
  assert.doesNotMatch(app, /backgroundUpdates === false/);
  assert.match(update, /void checkForUpdates\(\);/);
  assert.match(update, /setInterval\(\(\) => \{ void checkForUpdates\(\); \}, UPDATE_CHECK_INTERVAL_MS\)/);
});

test('the window shows real download progress, never a guessed percentage', () => {
  assert.match(html, /id="update-progress"/);
  assert.match(html, /id="update-progress-bar"/);
  assert.match(html, /id="update-progress-detail"/);
  assert.match(html, /role="progressbar"/);
  assert.match(update, /function renderUpdateProgress\(payload\)/);
  assert.match(update, /payload\.bytes_per_second/);
  assert.match(update, /payload\.percent/);
  // A step without a measurable share stays indeterminate.
  assert.match(update, /classList\.toggle\('is-indeterminate', !measurable\)/);
});

test('an available update is offered in the app, never in a GitHub page', () => {
  assert.match(html, /id="update-banner"/);
  assert.match(html, /id="btn-update-install"/);
  assert.match(html, /id="btn-update-later"/);
  assert.match(html, /id="btn-check-updates"/);
  assert.match(update, /invoke\('update_check'\)/);
  assert.match(update, /invoke\('update_install', \{ version: pendingUpdate\.version \}\)/);
  assert.match(app, /scheduleUpdateChecks\(\);/);
  // The window reports the verified outcome, and the old instruction to reopen
  // the app by hand is gone.
  assert.match(update, /invoke\('update_status'\)/);
  assert.match(update, /listen\('update-state'/);
  assert.doesNotMatch(app, /откройте его снова/);
  assert.doesNotMatch(app, /open it again/);
});
