#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! ByMeVPN Setup: one file that installs, repairs, updates and removes the app.
//!
//! Four ways to run it, chosen by the command line:
//!
//! * no arguments — the branded window, with a progress bar and one button-less
//!   flow: files, service, shortcuts, then the application opens;
//! * `--silent` — the same work with no window, for scripts and CI;
//! * `--update <request>` — the in-app updater hands over; this process waits
//!   for the application to close, replaces its files and starts it again;
//! * `--uninstall` — removes the app, its service, shortcuts and record.
//!
//! A silent run never builds a window, so an update costs no second window and
//! nothing appears on the desktop that the user did not ask for.

mod install;
mod payload;

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Install,
    Uninstall,
}

impl Mode {
    fn key(self) -> &'static str {
        match self {
            Mode::Install => "install",
            Mode::Uninstall => "uninstall",
        }
    }
}

/// What the window shows. Every value comes from a real step.
#[derive(Clone, Serialize)]
struct Progress {
    stage: &'static str,
    ru: String,
    percent: u8,
    mode: &'static str,
    done: bool,
    failed: bool,
    message: Option<String>,
}

impl Progress {
    fn starting(mode: Mode) -> Self {
        Self {
            stage: "preparing",
            ru: "Готовим установку…".to_string(),
            percent: 2,
            mode: mode.key(),
            done: false,
            failed: false,
            message: None,
        }
    }

    fn finished(mode: Mode, error: Option<String>) -> Self {
        let ru = match &error {
            Some(_) => "Установка не завершилась.".to_string(),
            None if mode == Mode::Uninstall => "ByMeVPN удалён.".to_string(),
            None => "Готово. ByMeVPN установлен.".to_string(),
        };
        Self {
            stage: if error.is_some() { "failed" } else { "done" },
            ru,
            percent: if error.is_some() { 0 } else { 100 },
            mode: mode.key(),
            done: true,
            failed: error.is_some(),
            message: error,
        }
    }
}

struct Shared {
    progress: Mutex<Progress>,
}

struct Options {
    silent: bool,
    uninstall: bool,
    no_launch: bool,
    directory: Option<PathBuf>,
    update: Option<PathBuf>,
    cleanup: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            silent: false,
            uninstall: false,
            no_launch: false,
            directory: None,
            update: None,
            cleanup: None,
        }
    }
}

fn clean_path(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    PathBuf::from(text.trim().trim_matches('"').to_string())
}

impl Options {
    fn parse(args: &[String]) -> Self {
        let mut options = Self::default();
        let mut index = 0;
        while index < args.len() {
            let argument = args[index].trim();
            match argument {
                "--silent" | "/S" | "-s" => options.silent = true,
                "--uninstall" | "/uninstall" => options.uninstall = true,
                "--no-launch" => options.no_launch = true,
                "--dir" | "/D" => {
                    index += 1;
                    options.directory = args.get(index).map(|value| PathBuf::from(value.trim()));
                }
                "--cleanup" => {
                    index += 1;
                    options.cleanup = args.get(index).map(|value| PathBuf::from(value.trim()));
                }
                "--update" => {
                    index += 1;
                    options.update = args.get(index).map(|value| PathBuf::from(value.trim()));
                    options.silent = true;
                }
                _ => {
                    if let Some(value) = argument
                        .strip_prefix("/D=")
                        .or_else(|| argument.strip_prefix("--dir="))
                    {
                        options.directory = Some(PathBuf::from(value));
                    } else if let Some(value) = argument.strip_prefix("--cleanup=") {
                        options.cleanup = Some(PathBuf::from(value));
                    } else if let Some(value) = argument.strip_prefix("--update=") {
                        options.update = Some(PathBuf::from(value));
                        options.silent = true;
                    }
                }
            }
            index += 1;
        }
        options.directory = options.directory.map(clean_path);
        options.update = options.update.map(clean_path);
        options
    }
}

/// The hand-off file the application writes before it closes. Only the fields
/// described by `src-tauri/src/update_state.rs` are needed here; unknown ones
/// are ignored, so both sides can evolve without breaking an update in flight.
#[derive(Deserialize)]
struct UpdateRequest {
    #[allow(dead_code)]
    version: String,
    correlation: String,
    #[serde(default)]
    installer: String,
    #[serde(default)]
    installer_sha256: String,
    update_dir: String,
    install_dir: String,
    parent_pid: u32,
}

fn normalized_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn same_path(left: &Path, right: &Path) -> bool {
    let left = normalized_path(left);
    !left.is_empty() && left == normalized_path(right)
}

fn path_parent(path: &Path) -> String {
    let text = normalized_path(path);
    match text.rsplit_once('\\') {
        Some((parent, _)) => parent.to_string(),
        None => String::new(),
    }
}

fn path_name(path: &Path) -> String {
    normalized_path(path)
        .rsplit('\\')
        .next()
        .unwrap_or_default()
        .to_string()
}

/// `%LOCALAPPDATA%\ByMeVPN\update`, the only folder the app stages updates in.
fn default_update_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ByMeVPN")
        .join("update")
}

/// An update hand-off is accepted only when every path points at the folders
/// the application itself uses. The helper runs with administrator rights, so
/// a hand-written request must never steer it into another folder or file.
fn validate_update(
    request: &UpdateRequest,
    request_path: &Path,
    exe: &Path,
    update_dir: &Path,
    install_dir: &Path,
) -> Result<(), ()> {
    let requested_update = PathBuf::from(request.update_dir.trim());
    let requested_install = PathBuf::from(request.install_dir.trim());
    let installer = PathBuf::from(request.installer.trim());
    if !same_path(&requested_update, update_dir)
        || path_parent(request_path) != normalized_path(&requested_update)
        || path_name(request_path) != "handoff-request.json"
    {
        return Err(());
    }
    if !same_path(&requested_install, install_dir) {
        return Err(());
    }
    if !same_path(&installer, exe)
        || path_parent(&installer) != normalized_path(&requested_update)
    {
        return Err(());
    }
    let digest = request.installer_sha256.trim().to_ascii_lowercase();
    if digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(());
    }
    Ok(())
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let options = Options::parse(&arguments);
    if let Some(directory) = options.cleanup.clone() {
        std::process::exit(run_cleanup(&directory));
    }
    if let Some(request) = options.update.clone() {
        std::process::exit(run_update(&request));
    }
    if options.uninstall {
        let code = if options.silent {
            run_uninstall(&options)
        } else {
            run_window(options, Mode::Uninstall)
        };
        std::process::exit(code);
    }
    let code = if options.silent {
        run_silent(&options)
    } else {
        run_window(options, Mode::Install)
    };
    std::process::exit(code);
}

/// Silent update: claim the hand-off, wait for the application, install, start.
fn run_update(request_path: &Path) -> i32 {
    let Ok(bytes) = std::fs::read(request_path) else {
        return 2;
    };
    let Ok(request) = serde_json::from_slice::<UpdateRequest>(&bytes) else {
        return 3;
    };
    let Ok(exe) = std::env::current_exe() else {
        return 3;
    };
    let expected_update_dir = default_update_dir();
    let installed = install::recorded_install_dir();
    let expected_install_dir = installed.unwrap_or_else(install::default_dir);
    let valid = validate_update(
        &request,
        request_path,
        &exe,
        &expected_update_dir,
        &expected_install_dir,
    );
    if valid.is_err() {
        install::log("update: request rejected");
        return 3;
    }
    let expected_digest = request.installer_sha256.trim().to_ascii_lowercase();
    if install::sha256_file(&exe).as_deref() != Some(expected_digest.as_str()) {
        install::log("update: installer digest mismatch");
        return 8;
    }
    let directory = PathBuf::from(request.install_dir.trim());
    let update_dir = PathBuf::from(request.update_dir.trim());
    if std::fs::create_dir_all(&update_dir).is_err() {
        return 4;
    }
    // The running application closes its window only after this file exists, so
    // a failed start never leaves the desktop without an application.
    let ack = serde_json::json!({
        "accepted": true,
        "helper_pid": std::process::id(),
        "correlation": request.correlation,
    });
    if std::fs::write(update_dir.join("handoff-ack.json"), ack.to_string()).is_err() {
        return 5;
    }

    let mut quiet = |_: install::Stage, _: String, _: u8| {};
    let payload = match payload::read_own() {
        Ok(payload) => payload,
        Err(_) => {
            install::launch(&directory);
            return 6;
        }
    };
    let result = install::install(&payload, &directory, Some(request.parent_pid), &mut quiet);
    if let Err(message) = &result {
        install::log(&format!("update: {message}"));
    }
    // Whatever happened, the user must end up with a working application.
    install::launch(&directory);
    match result {
        Ok(()) => 0,
        Err(_) => 7,
    }
}

fn run_silent(options: &Options) -> i32 {
    let directory = options
        .directory
        .clone()
        .unwrap_or_else(install::default_dir);
    let mut quiet = |_: install::Stage, _: String, _: u8| {};
    let payload = match payload::read_own() {
        Ok(payload) => payload,
        Err(message) => {
            install::log(&format!("payload: {message}"));
            return 2;
        }
    };
    match install::install(&payload, &directory, None, &mut quiet) {
        Ok(()) => {
            if !options.no_launch {
                install::launch(&directory);
            }
            0
        }
        Err(message) => {
            install::log(&format!("install: {message}"));
            3
        }
    }
}

fn run_uninstall(options: &Options) -> i32 {
    // The installed uninstaller knows its folder; a bare copy of the installer
    // falls back to --dir and then to the default location.
    let directory = options
        .directory
        .clone()
        .or_else(install::own_install_dir)
        .unwrap_or_else(install::default_dir);
    let mut quiet = |_: install::Stage, _: String, _: u8| {};
    match install::uninstall(&directory, &mut quiet) {
        Ok(()) => 0,
        Err(message) => {
            install::log(&format!("uninstall: {message}"));
            1
        }
    }
}

/// Removes the installation folder once the uninstaller has exited. The copy in
/// the temporary folder does this, because a running program cannot delete the
/// folder that holds it.
fn run_cleanup(directory: &Path) -> i32 {
    if !directory.exists() {
        return 0;
    }
    // Only a real ByMeVPN installation folder may be removed. Without this
    // check a hand-written `--cleanup` argument could delete any folder an
    // administrator can write to.
    if !directory.join(install::UNINSTALLER).exists()
        && !directory.join(install::APP_EXE).exists()
    {
        install::log("cleanup: not a ByMeVPN folder");
        return 2;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let mut last = String::new();
    while std::time::Instant::now() < deadline {
        match std::fs::remove_dir_all(directory) {
            Ok(()) => {
                install::log(&format!("cleanup removed {}", directory.display()));
                if let Ok(own) = std::env::current_exe() {
                    install::remove_file_soon(&own);
                }
                return 0;
            }
            Err(error) => {
                // The app or the service may still be shutting down.
                last = error.to_string();
                std::thread::sleep(std::time::Duration::from_millis(400));
            }
        }
    }
    install::log(&format!(
        "cleanup failed for {}: {last}",
        directory.display()
    ));
    1
}

/// Reports one step to the window and to the stored state.
struct Reporter {
    app: AppHandle,
    mode: Mode,
}

impl Reporter {
    fn emit(&self, stage: install::Stage, text: String, percent: u8) {
        let progress = Progress {
            stage: stage.key(),
            ru: text,
            percent,
            mode: self.mode.key(),
            done: false,
            failed: false,
            message: None,
        };
        if let Some(state) = self.app.try_state::<Shared>() {
            if let Ok(mut current) = state.progress.lock() {
                *current = progress.clone();
            }
        }
        let _ = self.app.emit("setup-progress", &progress);
    }
}

fn run_work(app: AppHandle, options: Options, mode: Mode) {
    let directory = options
        .directory
        .clone()
        .unwrap_or_else(install::default_dir);
    let reporter = Reporter {
        app: app.clone(),
        mode,
    };
    let mut report = |stage: install::Stage, text: String, percent: u8| {
        reporter.emit(stage, text, percent);
    };
    // The uninstaller is this executable without its payload, so removal must
    // never need one: it only deletes what an earlier install wrote.
    let outcome = match mode {
        Mode::Uninstall => install::uninstall(&directory, &mut report),
        Mode::Install => match payload::read_own() {
            Ok(payload) => install::install(&payload, &directory, None, &mut report),
            Err(message) => Err(message),
        },
    };

    let failed = outcome.is_err();
    let finished = Progress::finished(mode, outcome.err());
    if let Some(state) = app.try_state::<Shared>() {
        if let Ok(mut current) = state.progress.lock() {
            *current = finished.clone();
        }
    }
    let _ = app.emit("setup-progress", &finished);

    if failed {
        // The window stays open with the reason and a close button.
        return;
    }
    if mode == Mode::Install && !options.no_launch {
        install::launch(&directory);
    }
    std::thread::sleep(std::time::Duration::from_millis(1400));
    app.exit(0);
}

#[tauri::command]
fn setup_state(state: tauri::State<'_, Shared>) -> Progress {
    match state.progress.lock() {
        Ok(progress) => progress.clone(),
        Err(_) => Progress::finished(
            Mode::Install,
            Some("Не удалось прочитать состояние.".into()),
        ),
    }
}

#[tauri::command]
fn setup_close(app: AppHandle) {
    app.exit(0);
}

fn run_window(options: Options, mode: Mode) -> i32 {
    let builder = tauri::Builder::default()
        .manage(Shared {
            progress: Mutex::new(Progress::starting(mode)),
        })
        .invoke_handler(tauri::generate_handler![setup_state, setup_close])
        .setup(move |app| {
            let handle = app.handle().clone();
            // The window must be on screen before the first file is written, so
            // the work starts on its own thread after the page exists.
            std::thread::spawn(move || run_work(handle, options, mode));
            Ok(())
        });
    match builder.run(tauri::generate_context!()) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPDATE: &str = r"C:\Users\A\AppData\Local\ByMeVPN\update";
    const INSTALL: &str = r"C:\Program Files\ByMeVPN";
    const INSTALLER: &str = r"C:\Users\A\AppData\Local\ByMeVPN\update\ByMeVPN_0.0.15_x64-setup.exe";

    fn request(update_dir: &str, install_dir: &str, installer: &str) -> UpdateRequest {
        UpdateRequest {
            version: "0.0.15".into(),
            correlation: "c".into(),
            installer: installer.into(),
            installer_sha256: "a".repeat(64),
            update_dir: update_dir.into(),
            install_dir: install_dir.into(),
            parent_pid: 10,
        }
    }

    #[test]
    fn update_request_must_name_the_real_folders_and_installer() {
        let update = Path::new(UPDATE);
        let install = Path::new(INSTALL);
        let request_path = update.join("handoff-request.json");
        let exe = Path::new(INSTALLER);
        let good = request(UPDATE, INSTALL, INSTALLER);
        assert!(validate_update(&good, &request_path, exe, update, install).is_ok());
        // Windows paths are compared without case or separator differences.
        let same = request(
            r"c:/users/a/appdata/local/bymevpn/update",
            r"C:\PROGRAM FILES\BYMEVPN",
            r"C:\USERS\A\APPDATA\LOCAL\BYMEVPN\UPDATE\BYMEVPN_0.0.15_X64-SETUP.EXE",
        );
        assert!(validate_update(&same, &request_path, exe, update, install).is_ok());
        // A folder, install path or installer outside the expected places is refused.
        let wrong_update = request(r"C:\Windows", INSTALL, INSTALLER);
        assert!(validate_update(&wrong_update, &request_path, exe, update, install).is_err());
        let wrong_install = request(UPDATE, r"C:\Users\A\Downloads", INSTALLER);
        assert!(validate_update(&wrong_install, &request_path, exe, update, install).is_err());
        let wrong_exe = request(UPDATE, INSTALL, r"C:\Windows\System32\cmd.exe");
        assert!(validate_update(&wrong_exe, &request_path, exe, update, install).is_err());
        let mut bad_digest = request(UPDATE, INSTALL, INSTALLER);
        bad_digest.installer_sha256 = "zz".into();
        assert!(validate_update(&bad_digest, &request_path, exe, update, install).is_err());
    }
}
