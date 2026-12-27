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
    update_dir: String,
    install_dir: String,
    parent_pid: u32,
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
    let directory = PathBuf::from(&request.install_dir);
    let update_dir = PathBuf::from(&request.update_dir);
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
