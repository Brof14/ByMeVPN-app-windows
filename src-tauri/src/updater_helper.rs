//! The process that installs an update after the application has closed.
//!
//! The application cannot replace its own executable, and it must not close
//! before something has taken responsibility for the install. So it downloads
//! and verifies the installer, copies itself into the update directory, and
//! starts that copy with `--update-helper <request>`. Only after this module
//! has written its acknowledgement does the window close.
//!
//! The helper, in order:
//!
//! 1. takes a single-instance lock, so two updates can never run at once;
//! 2. re-checks the installer's SHA-256 before doing anything with it;
//! 3. waits for the application to exit (the installer needs its files free);
//! 4. runs the NSIS package silently and asks it to restart the application;
//! 5. reads the installed version back from Windows' uninstall record;
//! 6. makes sure the protection service is registered and running;
//! 7. waits for the restarted application to report that it verified itself;
//! 8. on a failed install, restores the binaries copied before the update.
//!
//! Every step is shown in a small branded window of its own, so a user never
//! watches an installer they did not start, and never sits in front of an empty
//! desktop wondering whether anything is happening.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::update_state::{self, HandoffAck, HandoffRequest, Phase};

/// Command-line flag that selects this mode.
pub const HELPER_FLAG: &str = "--update-helper";
/// Command-line flag for the elevated copy that restores a previous version.
pub const ROLLBACK_FLAG: &str = "--update-rollback";

const INSTALLER_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const PARENT_EXIT_TIMEOUT: Duration = Duration::from_secs(90);
const INSTALL_VERIFY_TIMEOUT: Duration = Duration::from_secs(60);
const SERVICE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the restarted application has to prove it works.
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(150);
/// The window stays up briefly after the outcome, so the result is readable.
const LINGER: Duration = Duration::from_secs(4);

const PRODUCT_NAME: &str = "ByMeVPN";
const SERVICE_RELATIVE: &str = "service/ByMeVPNService.exe";
const ENGINE_RELATIVE: &str = "vendor/runtime/windows-x64";

/// What the helper's window shows.
#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub stage: &'static str,
    pub ru: String,
    pub en: String,
    pub version: String,
    /// Set when the update stopped.
    pub error: Option<String>,
    /// Finished, successfully or not: the window may be closed.
    pub done: bool,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            stage: "preparing",
            ru: "Готовим обновление…".to_string(),
            en: "Preparing the update…".to_string(),
            version: String::new(),
            error: None,
            done: false,
        }
    }
}

/// Shared between the driver task and the window's commands.
pub struct HelperState(pub Mutex<Progress>);

/// The argument following `flag`, if present.
fn argument_after(flag: &str) -> Option<PathBuf> {
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == flag {
            return arguments.next().map(PathBuf::from);
        }
        if let Some(value) = argument.strip_prefix(&format!("{flag}=")) {
            return Some(PathBuf::from(value));
        }
    }
    None
}

pub fn helper_request() -> Option<PathBuf> {
    argument_after(HELPER_FLAG)
}

pub fn rollback_request() -> Option<PathBuf> {
    argument_after(ROLLBACK_FLAG)
}

fn read_request(path: &PathBuf) -> Option<HandoffRequest> {
    update_state::read_json(path)
}

fn publish(app: &AppHandle, progress: Progress) {
    if let Some(state) = app.try_state::<HelperState>() {
        if let Ok(mut current) = state.0.lock() {
            *current = progress.clone();
        }
    }
    let _ = app.emit("helper-progress", progress);
}

fn stage(app: &AppHandle, version: &str, key: &'static str, ru: &str, en: &str) {
    publish(
        app,
        Progress {
            stage: key,
            ru: ru.to_string(),
            en: en.to_string(),
            version: version.to_string(),
            error: None,
            done: false,
        },
    );
}

fn stop(app: &AppHandle, version: &str, message: String, en: &str) {
    publish(
        app,
        Progress {
            stage: "failed",
            ru: message.clone(),
            en: en.to_string(),
            version: version.to_string(),
            error: Some(message),
            done: true,
        },
    );
}

/// Writes the attempt's outcome, keeping the correlation id of the attempt.
fn record(app: &AppHandle, request: &HandoffRequest, phase: Phase, error: Option<&str>) {
    let dir = update_state::default_dir();
    let mut state = update_state::load_at(&dir);
    if state.correlation.is_empty() {
        state.correlation = request.correlation.clone();
        state.target_version = Some(request.version.clone());
        state.previous_version = request.previous_version.clone();
    }
    let now = update_state::now_secs();
    match phase {
        Phase::Failed => state.fail("UPDATE_INSTALL_FAILED", error.unwrap_or(""), now),
        Phase::RolledBack => state.rolled_back(
            "UPDATE_ROLLED_BACK",
            error.unwrap_or("Восстановлена предыдущая версия."),
            now,
        ),
        Phase::Succeeded => state.succeed(now),
        other => state.set_phase(other, now),
    }
    let _ = update_state::save_at(&dir, &state);
    let _ = app.emit("update-state", &crate::updater::snapshot());
}

/// Claims the single-instance lock. A lock left behind by a helper that was
/// killed is reclaimed only when its process is gone.
fn take_lock(dir: &std::path::Path) -> bool {
    let path = update_state::lock_path(dir);
    for attempt in 0..2 {
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                let _ = write!(file, "{}", std::process::id());
                return true;
            }
            Err(_) => {
                let owner = std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| text.trim().parse::<u32>().ok())
                    .unwrap_or(0);
                if attempt == 0 && !crate::process_util::is_alive(owner) {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                return false;
            }
        }
    }
    false
}

/// Claims the update inside the process Windows started with `--update-helper`.
///
/// The application is its own helper: the copied executable is launched with
/// the same configuration and rights, which is why it can reuse this window,
/// its assets and its tray without a second binary in the installer. It hides
/// the VPN window, shows the progress window and drives the installation in the
/// background. Whenever the update cannot be claimed, it returns without
/// acknowledging, and the running application stays open instead of closing.
pub fn start(app: &AppHandle, request_path: PathBuf) {
    let Some(request) = read_request(&request_path) else {
        app.exit(2);
        return;
    };
    let dir = PathBuf::from(&request.update_dir);
    let initial = Progress {
        stage: "preparing",
        ru: "Готовим обновление…".to_string(),
        en: "Preparing the update…".to_string(),
        version: request.version.clone(),
        error: None,
        done: false,
    };
    if app.try_state::<HelperState>().is_none() {
        app.manage(HelperState(Mutex::new(initial.clone())));
    }
    // Two helpers must never install at once: the second one leaves at once.
    if !take_lock(&dir) {
        app.exit(0);
        return;
    }
    // The installer must still be the file the application verified. A helper
    // that cannot prove it must not acknowledge the handoff at all.
    let installer = PathBuf::from(&request.installer);
    let digest = crate::updater::hash_file(&installer).unwrap_or_default();
    if digest != request.installer_sha256 {
        let mut state = update_state::load_at(&dir);
        state.fail(
            "UPDATE_INTEGRITY_FAILED",
            "Обновление скачалось с ошибкой и было отменено.",
            update_state::now_secs(),
        );
        let _ = update_state::save_at(&dir, &state);
        let _ = std::fs::remove_file(update_state::lock_path(&dir));
        app.exit(3);
        return;
    }
    let ack = HandoffAck {
        accepted: true,
        helper_pid: std::process::id(),
        correlation: request.correlation.clone(),
    };
    if update_state::write_json(&update_state::ack_path(&dir), &ack).is_err() {
        let _ = std::fs::remove_file(update_state::lock_path(&dir));
        app.exit(4);
        return;
    }
    publish(app, initial);
    if let Some(window) = app.get_webview_window("updater") {
        let _ = window.show();
        let _ = window.set_focus();
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        drive(handle.clone(), request).await;
        tokio::time::sleep(LINGER).await;
        handle.exit(0);
    });
}

#[tauri::command]
pub fn helper_progress(app: AppHandle) -> Progress {
    app.try_state::<HelperState>()
        .and_then(|state| state.0.lock().ok().map(|progress| progress.clone()))
        .unwrap_or_default()
}

#[tauri::command]
pub fn helper_close(app: AppHandle) {
    app.exit(0);
}

/// The whole installation, with one report per step.
async fn drive(app: AppHandle, request: HandoffRequest) {
    let version = request.version.clone();
    record(&app, &request, Phase::Installing, None);
    stage(
        &app,
        &version,
        "waiting",
        "Закрываем приложение…",
        "Closing the app…",
    );
    let parent = request.parent_pid;
    let exited = tokio::task::spawn_blocking(move || {
        crate::process_util::wait_for_exit(parent, PARENT_EXIT_TIMEOUT)
    })
    .await
    .unwrap_or(false);
    if !exited {
        let message = "Приложение не закрылось, поэтому установка отменена.";
        record(&app, &request, Phase::Failed, Some(message));
        stop(
            &app,
            &version,
            message.to_string(),
            "The app did not close, so the update was cancelled.",
        );
        return;
    }

    stage(
        &app,
        &version,
        "installing",
        &format!("Устанавливаем ByMeVPN {version}…"),
        &format!("Installing ByMeVPN {version}…"),
    );
    match run_installer(&request).await {
        Ok(0) => {}
        Ok(code) => {
            let message = "Установщик завершился с ошибкой.";
            let restored = roll_back(&app, &request).await;
            if restored {
                record(&app, &request, Phase::RolledBack, Some(message));
                stop(
                    &app,
                    &version,
                    "Обновление не установилось. Предыдущая версия восстановлена.".to_string(),
                    "The update failed. The previous version was restored.",
                );
            } else {
                record(&app, &request, Phase::Failed, Some(message));
                stop(
                    &app,
                    &version,
                    format!("Установщик завершился с ошибкой (код {code})."),
                    "The installer failed.",
                );
            }
            return;
        }
        Err(problem) => {
            let message = "Не удалось запустить установщик.";
            record(&app, &request, Phase::Failed, Some(&problem));
            stop(
                &app,
                &version,
                message.to_string(),
                "The installer could not be started.",
            );
            return;
        }
    }

    record(&app, &request, Phase::VerifyingInstall, None);
    stage(
        &app,
        &version,
        "verifying",
        "Проверяем новую версию…",
        "Checking the new version…",
    );
    let installed = wait_for_installed_version(&version).await;
    if !installed {
        let message = "Новая версия не установилась.";
        let restored = roll_back(&app, &request).await;
        if restored {
            record(&app, &request, Phase::RolledBack, Some(message));
            stop(
                &app,
                &version,
                "Новая версия не установилась. Предыдущая версия восстановлена.".to_string(),
                "The new version was not installed. The previous version was restored.",
            );
        } else {
            record(&app, &request, Phase::Failed, Some(message));
            stop(
                &app,
                &version,
                "Новая версия не установилась. Установите приложение заново.".to_string(),
                "The new version was not installed.",
            );
        }
        return;
    }

    stage(
        &app,
        &version,
        "service",
        "Обновляем службу защиты…",
        "Updating the protection service…",
    );
    let service =
        tokio::task::spawn_blocking(|| crate::service_health::ensure_running(SERVICE_TIMEOUT))
            .await
            .ok();
    if let Some(health) = &service {
        if matches!(health.state, crate::service_health::State::NotInstalled) {
            let message = "Служба защиты не установилась.";
            let restored = roll_back(&app, &request).await;
            record(
                &app,
                &request,
                if restored {
                    Phase::RolledBack
                } else {
                    Phase::Failed
                },
                Some(message),
            );
            stop(
                &app,
                &version,
                if restored {
                    "Служба защиты не установилась. Предыдущая версия восстановлена.".to_string()
                } else {
                    "Служба защиты не установилась. Установите приложение заново.".to_string()
                },
                "The protection service is missing.",
            );
            return;
        }
    }

    record(&app, &request, Phase::Launching, None);
    stage(
        &app,
        &version,
        "starting",
        "Запускаем ByMeVPN…",
        "Starting ByMeVPN…",
    );
    // The installer restarts the app itself (`/R`), which is what runs it as
    // the signed-in user rather than as the elevated installer.
    if let Some(health) = service.as_ref() {
        if !health.state.is_usable() {
            // The app still starts and reports the service state itself; the
            // update is not called failed for a service that is starting.
            stage(
                &app,
                &version,
                "service",
                &health.message,
                "The protection service is not ready yet.",
            );
        }
    }

    let confirmed = wait_for_confirmation(&request).await;
    if confirmed {
        record(&app, &request, Phase::Succeeded, None);
        // The installer and the rollback copy are no longer needed; keeping
        // them would leave a second installer-sized file on every user's disk.
        cleanup_after_success(&request);
        publish(
            &app,
            Progress {
                stage: "done",
                ru: format!("Готово. ByMeVPN {version} установлен."),
                en: format!("Done. ByMeVPN {version} is installed."),
                version,
                error: None,
                done: true,
            },
        );
    } else {
        let message = "Новая версия запустилась, но не подтвердила работу.";
        record(&app, &request, Phase::Failed, Some(message));
        stop(
            &app,
            &version,
            "Приложение установлено, но не подтвердило запуск. Откройте ByMeVPN.".to_string(),
            "The app was installed but did not confirm its start.",
        );
    }
}

/// Removes the staging files of a finished update. The helper's own copy stays
/// until the process ends, because Windows will not delete a running image.
fn cleanup_after_success(request: &HandoffRequest) {
    let _ = std::fs::remove_file(&request.installer);
    let _ = std::fs::remove_file(format!("{}.part", request.installer));
    let _ = std::fs::remove_dir_all(&request.backup_dir);
}

/// Runs the silent installer, asking it to start the app afterwards.
async fn run_installer(request: &HandoffRequest) -> Result<i32, String> {
    let installer = PathBuf::from(&request.installer);
    if !installer.exists() {
        return Err("installer missing".to_string());
    }
    let arguments = format!("--after-update {}", request.version);
    let run = tokio::task::spawn_blocking(move || {
        let mut command = std::process::Command::new(&installer);
        command.arg("/S").arg("/R").arg("/ARGS").arg(&arguments);
        crate::process_util::detach(&mut command);
        command.status()
    });
    match tokio::time::timeout(INSTALLER_TIMEOUT, run).await {
        Ok(Ok(Ok(status))) => Ok(status.code().unwrap_or(-1)),
        Ok(Ok(Err(error))) => Err(error.to_string()),
        Ok(Err(_)) => Err("installer task failed".to_string()),
        Err(_) => Err("installer timed out".to_string()),
    }
}

/// Waits for Windows' uninstall record to name the new version. The installer
/// writes it after the files are in place, so it is a real confirmation rather
/// than the exit code of a program that may have skipped the copy.
async fn wait_for_installed_version(version: &str) -> bool {
    let deadline = std::time::Instant::now() + INSTALL_VERIFY_TIMEOUT;
    while std::time::Instant::now() < deadline {
        if crate::process_util::installed_version(PRODUCT_NAME).as_deref() == Some(version) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    crate::process_util::installed_version(PRODUCT_NAME).as_deref() == Some(version)
}

/// Waits for the restarted application to write its confirmation.
async fn wait_for_confirmation(request: &HandoffRequest) -> bool {
    let dir = PathBuf::from(&request.update_dir);
    let path = update_state::confirm_path(&dir);
    let deadline = std::time::Instant::now() + CONFIRM_TIMEOUT;
    while std::time::Instant::now() < deadline {
        if let Some(confirmation) = update_state::read_json::<update_state::Confirmation>(&path) {
            if confirmation.correlation == request.correlation
                && confirmation.version == request.version
            {
                return true;
            }
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    false
}

/// Restores the binaries copied before the update. Copying into the install
/// directory needs the standard Windows elevation prompt, so it happens in an
/// elevated copy of this helper.
async fn roll_back(app: &AppHandle, request: &HandoffRequest) -> bool {
    let version = request.version.clone();
    stage(
        app,
        &version,
        "rollback",
        "Восстанавливаем предыдущую версию…",
        "Restoring the previous version…",
    );
    let backup = PathBuf::from(&request.backup_dir);
    if !backup.join("ByMeVPN.exe").exists() {
        return false;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let request_path = update_state::request_path(&update_state::default_dir());
    if !request_path.exists() {
        return false;
    }
    let arguments = format!("{ROLLBACK_FLAG} \"{}\"", request_path.to_string_lossy());
    let copied =
        tokio::task::spawn_blocking(move || crate::process_util::run_elevated(&exe, &arguments))
            .await
            .ok()
            .flatten();
    if copied != Some(0) {
        return false;
    }
    // The old service binary is registered again; ask Windows to start it.
    let _ = tokio::task::spawn_blocking(|| crate::service_health::ensure_running(SERVICE_TIMEOUT))
        .await;
    launch_installed_app(&request.exe);
    true
}

/// Starts the installed application as the signed-in user.
fn launch_installed_app(exe: &str) {
    let mut command = std::process::Command::new(exe);
    crate::process_util::detach(&mut command);
    let _ = command.spawn();
}

/// Entry point for the elevated rollback copy. Returns the process exit code.
pub fn run_rollback(request_path: PathBuf) -> i32 {
    let Some(request) = read_request(&request_path) else {
        return 2;
    };
    let backup = PathBuf::from(&request.backup_dir);
    let install = PathBuf::from(&request.install_dir);
    if !backup.join("ByMeVPN.exe").exists() {
        return 3;
    }
    if std::fs::copy(backup.join("ByMeVPN.exe"), install.join("ByMeVPN.exe")).is_err() {
        return 4;
    }
    let service_backup = backup.join("ByMeVPNService.exe");
    let service_target = install.join(SERVICE_RELATIVE);
    if service_backup.exists() && std::fs::copy(&service_backup, &service_target).is_err() {
        return 5;
    }
    if service_target.exists() {
        let engine = install.join(ENGINE_RELATIVE);
        let mut command = std::process::Command::new(&service_target);
        command
            .arg("--install")
            .arg("--client")
            .arg(install.join("ByMeVPN.exe"))
            .arg("--engine")
            .arg(engine);
        crate::process_util::detach(&mut command);
        let _ = command.status();
    }
    0
}
