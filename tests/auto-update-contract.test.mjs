import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

// The Windows checkout uses CRLF; a pattern that spans two lines must not
// depend on which line ending the runner checked out.
const read = p =>
  readFileSync(new URL('../' + p, import.meta.url), 'utf8').replace(/\r\n/g, '\n');
const updater = read('src-tauri/src/updater.rs');
const helper = read('src-tauri/src/updater_helper.rs');
const state = read('src-tauri/src/update_state.rs');
const main = read('src-tauri/src/main.rs');
const service = read('src-tauri/src/service.rs');
const html = read('ui/index.html');
const app = read('ui/app.js');
const helperPage = read('ui/updater.html');
const config = JSON.parse(read('src-tauri/tauri.conf.json'));

test('the download path stays private, verified and resumable', () => {
  assert.match(updater, /https:\/\/api\.github\.com\/repos\/Brof14\/ByMeVPN-app-windows\/releases\/latest/);
  assert.match(updater, /\.https_only\(true\)/);
  assert.match(updater, /Policy::none\(\)/);
  assert.match(updater, /MAX_INSTALLER_BYTES/);
  assert.match(updater, /published_digest\(/);
  assert.match(updater, /\.arg\(|resume_from|bytes=\{resume_from\}-/);
  // A partial file is kept for the exact installer it belongs to, so an
  // interrupted download resumes instead of starting over.
  assert.match(updater, /fn remove_other_partials\(directory: &Path, keep: &str\)/);
  assert.match(updater, /let keep = format!\("\{keep\}\.part"\);/);
});

test('the window never closes before a helper owns the installation', () => {
  assert.match(updater, /fn stage_handoff\(/);
  assert.match(updater, /HELPER_NAME_PREFIX/);
  // The helper is a copy of this executable, so the installer can replace the
  // original file while the helper keeps running.
  assert.match(updater, /std::fs::copy\(&exe, &helper_path\)/);
  assert.match(updater, /--update-helper/);
  assert.match(updater, /await_ack\(dir, &request, &mut helper\)/);
  assert.match(updater, /if ack\.accepted && ack\.correlation == request\.correlation/);
  assert.match(updater, /if !crate::process_util::is_alive\(ack\.helper_pid\)/);
  // No acknowledgement means no exit: the application keeps working.
  assert.match(updater, /Stage::Handoff, "no acknowledgement"/);
  // The command exits only after the handoff resolved.
  const command = updater.split('pub async fn update_install(')[1].split(/\r?\n}\r?\n/)[0];
  assert.match(command, /let handoff = install\(&app, &version\)\.await\?;/);
  assert.match(command, /handle\.exit\(0\);/);
});

test('the helper installs, verifies, restarts and can roll back', () => {
  assert.match(helper, /pub const HELPER_FLAG: &str = "--update-helper";/);
  assert.match(helper, /pub const ROLLBACK_FLAG: &str = "--update-rollback";/);
  // One helper at a time, and a lock left by a dead process is reclaimed.
  assert.match(helper, /fn take_lock\(dir: &std::path::Path\) -> bool/);
  assert.match(helper, /create_new\(true\)/);
  assert.match(helper, /if attempt == 0 && !crate::process_util::is_alive\(owner\)/);
  // The file the application verified is verified again before it runs.
  assert.match(helper, /crate::updater::hash_file\(&installer\)/);
  assert.match(helper, /if digest != request\.installer_sha256 \{/);
  // The installer runs silently but elevated: a per-machine package cannot
  // write into Program Files from a standard-user helper.
  assert.match(helper, /crate::process_util::run_elevated\(&installer, &arguments\)/);
  assert.match(helper, /--after-update \{\}/);
  // The installer never restarts the app itself (`/R` would relaunch it
  // elevated); the helper starts it as the signed-in user instead.
  assert.doesNotMatch(helper, /\.arg\("\/R"\)/);
  assert.match(helper, /launch_installed_app\(&request\.exe\);\n\s+if let Some\(health\)/);
  // A dismissed elevation prompt is its own outcome and never a rollback.
  assert.match(helper, /cancelled: code == crate::process_util::ERROR_CANCELLED/);
  assert.match(helper, /if problem\.cancelled \{/);
  // Exit codes are not proof: the installed version is read back.
  assert.match(helper, /fn wait_for_installed_version\(version: &str\) -> bool/);
  assert.match(helper, /crate::process_util::installed_version\(PRODUCT_NAME\)/);
  // The service must come back and the new window must confirm itself.
  assert.match(helper, /crate::service_health::ensure_running\(SERVICE_TIMEOUT\)/);
  assert.match(helper, /fn wait_for_confirmation\(request: &HandoffRequest\) -> bool/);
  // Rollback restores the copied binaries with the standard elevation prompt.
  assert.match(helper, /async fn roll_back\(/);
  assert.match(helper, /crate::process_util::run_elevated\(&exe, &arguments\)/);
  assert.match(helper, /pub fn run_rollback\(request_path: PathBuf\) -> i32/);
  assert.match(helper, /\.arg\("--install"\)/);
});

test('the helper owns its own branded progress window', () => {
  const updaterWindow = (config.app.windows || []).find(w => w.label === 'updater');
  assert.ok(updaterWindow, 'the updater window is configured');
  assert.equal(updaterWindow.url, 'updater.html');
  assert.equal(updaterWindow.visible, false);
  assert.equal(updaterWindow.decorations, false);
  assert.match(helperPage, /listen\('helper-progress'/);
  assert.match(helperPage, /invoke\('helper_progress'\)/);
  assert.match(helperPage, /update-progress|updater-bar/);
  // The helper process is the same binary, so its two commands are registered
  // with the application's others.
  assert.match(main, /updater_helper::helper_progress,/);
  assert.match(main, /updater_helper::helper_close,/);
  assert.match(helper, /pub fn helper_close\(app: AppHandle\)/);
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

test('the helper mode takes over before the VPN window is shown', () => {
  const setup = main.slice(main.indexOf('.setup(|app| {'));
  const helperIndex = setup.indexOf('updater_helper::helper_request()');
  const showIndex = setup.indexOf('let _ = window.show();');
  assert.ok(helperIndex > 0, 'the setup checks for a helper request');
  assert.ok(showIndex > helperIndex, 'the VPN window is shown only outside helper mode');
  assert.match(setup, /updater_helper::start\(app\.handle\(\), request\);/);
  assert.match(setup, /return Ok\(\(\)\);/);
  // Both helper commands are reachable from the helper window.
  assert.match(main, /updater_helper::helper_progress,/);
  assert.match(main, /updater_helper::helper_close,/);
  // The elevated rollback copy still exits before any window is built.
  const body = main.split('fn main() {')[1];
  assert.ok(body.indexOf('updater_helper::rollback_request()') < body.indexOf('tauri::Builder::default()'));
});

test('background updates are on by default and can be switched off', () => {
  assert.match(service, /"backgroundUpdates": true,/);
  assert.match(service, /\\| "backgroundUpdates" \\|/);
  assert.match(html, /id="set-background-updates" checked/);
  assert.match(html, /data-i18n="background_updates_title"/);
  assert.match(app, /handleSettingChange\('backgroundUpdates'/);
  assert.match(app, /if \(state\.settings\.backgroundUpdates === false\) return;/);
  assert.match(app, /setInterval\(\(\) => \{ void checkForUpdates\(\); \}, UPDATE_CHECK_INTERVAL_MS\)/);
});

test('the window shows real download progress, never a guessed percentage', () => {
  assert.match(html, /id="update-progress"/);
  assert.match(html, /id="update-progress-bar"/);
  assert.match(html, /id="update-progress-detail"/);
  assert.match(html, /role="progressbar"/);
  assert.match(app, /function renderUpdateProgress\(payload\)/);
  assert.match(app, /payload\.bytes_per_second/);
  assert.match(app, /payload\.percent/);
  // A step without a measurable share stays indeterminate.
  assert.match(app, /classList\.toggle\('is-indeterminate', !measurable\)/);
});

test('an available update is offered in the app, never in a GitHub page', () => {
  assert.match(html, /id="update-banner"/);
  assert.match(html, /id="btn-update-install"/);
  assert.match(html, /id="btn-update-later"/);
  assert.match(html, /id="btn-check-updates"/);
  assert.match(app, /invoke\('update_check'\)/);
  assert.match(app, /invoke\('update_install', \{ version: pendingUpdate\.version \}\)/);
  assert.match(app, /scheduleUpdateChecks\(\);/);
  // The window reports the verified outcome, and the old instruction to reopen
  // the app by hand is gone.
  assert.match(app, /invoke\('update_status'\)/);
  assert.match(app, /listen\('update-state'/);
  assert.doesNotMatch(app, /откройте его снова/);
  assert.doesNotMatch(app, /open it again/);
});
