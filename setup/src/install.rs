//! What the installer does to the machine, in the order a user sees it.
//!
//! The same steps serve a first install, an upgrade started by the application
//! and a removal:
//!
//! 1. end the running application (and wait for it, so its files are free);
//! 2. stop the protection service;
//! 3. unpack the new files into a staging folder inside the installation and
//!    only then move them into place, so a failed unpack never leaves a mix of
//!    old and new binaries;
//! 4. register and start the service;
//! 5. create the shortcuts and the Windows uninstall entry;
//! 6. start the application again.
//!
//! Nothing here shows a window: the caller reports progress, so the branded
//! window and the silent update run share one implementation.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::payload::Payload;

pub const PRODUCT: &str = "ByMeVPN";
pub const APP_EXE: &str = "ByMeVPN.exe";
pub const SERVICE_EXE: &str = "ByMeVPNService.exe";
pub const SERVICE_NAME: &str = "ByMeVPNService";
pub const UNINSTALLER: &str = "Uninstall.exe";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\ByMeVPN";
const ENGINE_DIR: &str = "vendor/runtime/windows-x64";

/// One step of the install, with the text the window shows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Closing,
    Files,
    Service,
    Shortcuts,
    Register,
    Starting,
    Removing,
    Done,
}

impl Stage {
    pub fn key(self) -> &'static str {
        match self {
            Stage::Closing => "closing",
            Stage::Files => "files",
            Stage::Service => "service",
            Stage::Shortcuts => "shortcuts",
            Stage::Register => "register",
            Stage::Starting => "starting",
            Stage::Removing => "removing",
            Stage::Done => "done",
        }
    }

    pub fn ru(self) -> &'static str {
        match self {
            Stage::Closing => "Закрываем работающее приложение…",
            Stage::Files => "Распаковываем файлы…",
            Stage::Service => "Устанавливаем службу защиты…",
            Stage::Shortcuts => "Создаём ярлыки…",
            Stage::Register => "Регистрируем приложение в системе…",
            Stage::Starting => "Запускаем ByMeVPN…",
            Stage::Removing => "Удаляем файлы приложения…",
            Stage::Done => "Готово",
        }
    }
}

/// Progress callback: the step, its text and how far the bar should be.
pub type Report<'a> = &'a mut dyn FnMut(Stage, String, u8);

/// A line in `%TEMP%\bymevpn-setup.log`.
///
/// The installer has no console and no window in silent mode, so this file is
/// the only place a failure explains itself when a script or the in-app updater
/// starts it. It holds no paths from the user and no secrets.
pub fn log(message: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("bymevpn-setup.log");
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    else {
        return;
    };
    let _ = writeln!(file, "{message}");
}

/// The installation folder that Windows "Apps & features" records, when one
/// exists. Used to check that an update replaces the installed copy and not a
/// folder named by a hand-written request.
pub fn recorded_install_dir() -> Option<PathBuf> {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(UNINSTALL_KEY).ok()?;
    let value: String = key.get_value("InstallLocation").ok()?;
    let trimmed = value.trim().trim_matches('"');
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

/// SHA-256 of a file as lower-case hex, or `None` when it cannot be read.
pub fn sha256_file(path: &Path) -> Option<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = std::io::Read::read(&mut file, &mut buffer).ok()?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    Some(digest.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// `%ProgramFiles%\ByMeVPN`.
pub fn default_dir() -> PathBuf {
    std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
        .join(PRODUCT)
}

/// Keeps a console window from flashing for every helper command.
fn hidden(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = command;
    }
}

fn run(program: &Path, arguments: &[&str]) -> i32 {
    let mut command = Command::new(program);
    command.args(arguments);
    hidden(&mut command);
    command
        .status()
        .ok()
        .and_then(|status| status.code())
        .unwrap_or(-1)
}

/// Whether `pid` still names a running process.
#[cfg(windows)]
pub fn is_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE as u32
    }
}

#[cfg(not(windows))]
pub fn is_alive(pid: u32) -> bool {
    pid != 0 && Path::new(&format!("/proc/{pid}")).exists()
}

/// Waits for the application to end before its files are replaced.
///
/// The update path knows the exact process; a normal install only knows the
/// image name, so the window that the user closed keeps its files until the
/// tray process is gone too. A timeout is not an error: the copy below reports
/// a file that is still busy with a clear message.
fn wait_for_application(pid: Option<u32>) {
    if let Some(pid) = pid {
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline && is_alive(pid) {
            std::thread::sleep(Duration::from_millis(120));
        }
    }
    let system = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let taskkill = system.join("System32").join("taskkill.exe");
    let _ = run(&taskkill, &["/F", "/IM", APP_EXE, "/T"]);
    // The tray process exits on its own signal; give it a moment to do so.
    std::thread::sleep(Duration::from_millis(350));
}

fn system_tool(name: &str) -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
        .join(name)
}

/// Asks the service to stop and waits until its own file is free.
fn stop_service(directory: &Path) {
    let sc = system_tool("sc.exe");
    let _ = run(&sc, &["stop", SERVICE_NAME]);
    let binary = directory.join("service").join(SERVICE_EXE);
    if !binary.exists() {
        return;
    }
    // A sharing violation on that exact file is the honest answer to "is the
    // service still running": it is what would break the replacement.
    for _ in 0..40 {
        if std::fs::OpenOptions::new()
            .append(true)
            .open(&binary)
            .is_ok()
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Registers and starts the protection service, retried like the app's own
/// repair does: Windows can refuse both for a moment after a previous run.
fn install_service(directory: &Path) -> Result<(), String> {
    let binary = directory.join("service").join(SERVICE_EXE);
    if !binary.exists() {
        return Ok(());
    }
    let client = directory.join(APP_EXE);
    let engine = directory.join(ENGINE_DIR);
    for attempt in 0..5 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(500));
        }
        let code = run(
            &binary,
            &[
                "--install",
                "--client",
                &client.to_string_lossy(),
                "--engine",
                &engine.to_string_lossy(),
            ],
        );
        if code == 0 {
            break;
        }
    }
    let sc = system_tool("sc.exe");
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(400));
        }
        if run(&sc, &["start", SERVICE_NAME]) == 0 {
            return Ok(());
        }
    }
    // The application still works without the service and reports it honestly,
    // so a service that will not start does not fail the whole installation.
    Ok(())
}

/// Quotes a path for a single-quoted PowerShell string.
fn ps_quote(value: &Path) -> String {
    format!("'{}'", value.to_string_lossy().replace('\'', "''"))
}

fn run_powershell(script: &str) -> Result<(), String> {
    let path = std::env::temp_dir().join(format!("bymevpn-setup-{}.ps1", std::process::id()));
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(script.as_bytes());
    std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
    let powershell = system_tool("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let program = if powershell.exists() {
        powershell
    } else {
        PathBuf::from("powershell.exe")
    };
    let mut command = Command::new(program);
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-File",
    ]);
    command.arg(&path);
    hidden(&mut command);
    command.stdout(std::process::Stdio::null());
    command.stderr(std::process::Stdio::piped());
    let output = command.output();
    let _ = std::fs::remove_file(&path);
    match output {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let detail = String::from_utf8_lossy(&output.stderr);
            let lines: Vec<&str> = detail
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .take(4)
                .collect();
            let text = if lines.is_empty() {
                "команда завершилась с ошибкой".to_string()
            } else {
                lines.join(" | ")
            };
            Err(format!("PowerShell: {text}"))
        }
        Err(error) => Err(format!("PowerShell: {error}")),
    }
}

/// The folder of the installed app, taken from this executable when it is the
/// installed uninstaller.
pub fn own_install_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if exe.file_name()? != UNINSTALLER {
        return None;
    }
    exe.parent().map(Path::to_path_buf)
}

fn create_shortcuts(directory: &Path) -> Result<(), String> {
    let app = directory.join(APP_EXE);
    let uninstaller = directory.join(UNINSTALLER);
    // The shell's own special folders are used instead of environment
    // variables, so a redirected Start menu or desktop still gets its link.
    // Windows PowerShell reads the script as ANSI, so a Russian link name is
    // built from code points instead of being written into the script.
    let script = format!(
        "$ErrorActionPreference = 'Continue'\n\
         $remove = (-join ([char[]](0x423, 0x434, 0x430, 0x43B, 0x438, 0x442, 0x44C))) + ' ByMeVPN.lnk'\n\
         $shell = New-Object -ComObject WScript.Shell\n\
         $problems = New-Object System.Collections.ArrayList\n\
         function New-Link($name, $target, $working, $icon, $folder) {{\n\
           try {{\n\
             if (-not (Test-Path -LiteralPath $folder)) {{ New-Item -ItemType Directory -Force -Path $folder | Out-Null }}\n\
             $path = Join-Path $folder $name\n\
             $link = $shell.CreateShortcut($path)\n\
             $link.TargetPath = $target\n\
             $link.WorkingDirectory = $working\n\
             $link.IconLocation = \"$icon,0\"\n\
             $link.Description = 'ByMeVPN'\n\
             $link.Save()\n\
           }} catch {{\n\
             [void]$problems.Add($name + ': ' + $_.Exception.Message)\n\
           }}\n\
         }}\n\
         $menu = [Environment]::GetFolderPath('CommonPrograms')\n\
         $desktop = [Environment]::GetFolderPath('CommonDesktop')\n\
         if ($menu) {{ New-Link 'ByMeVPN.lnk' {app} {dir} {icon} $menu }}\n\
         if ($desktop) {{ New-Link 'ByMeVPN.lnk' {app} {dir} {icon} $desktop }}\n\
         if ($menu) {{ New-Link $remove {uninstaller} {dir} {icon} $menu }}\n\
         if ($problems.Count -gt 0) {{ Write-Error ($problems -join ' | '); exit 1 }}\n\
         exit 0\n",
        app = ps_quote(&app),
        uninstaller = ps_quote(&uninstaller),
        dir = ps_quote(directory),
        icon = ps_quote(&app),
    );
    run_powershell(&script)
}

fn remove_shortcuts() {
    let script = "$ErrorActionPreference = 'SilentlyContinue'\n\
         $remove = (-join ([char[]](0x423, 0x434, 0x430, 0x43B, 0x438, 0x442, 0x44C))) + ' ByMeVPN.lnk'\n\
         $menu = [Environment]::GetFolderPath('CommonPrograms')\n\
         $desktop = [Environment]::GetFolderPath('CommonDesktop')\n\
         if ($menu) {\n\
           Remove-Item -LiteralPath (Join-Path $menu 'ByMeVPN.lnk') -Force\n\
           Remove-Item -LiteralPath (Join-Path $menu $remove) -Force\n\
           Remove-Item -LiteralPath (Join-Path $menu 'ByMeVPN') -Force -Recurse\n\
         }\n\
         if ($desktop) { Remove-Item -LiteralPath (Join-Path $desktop 'ByMeVPN.lnk') -Force }\n\
         exit 0\n";
    let _ = run_powershell(script);
}

fn directory_size(directory: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return 0;
    };
    let mut total = 0;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            total += directory_size(&entry.path());
        } else {
            total += meta.len();
        }
    }
    total
}

/// The Windows "Apps & features" record, so the install can be removed like
/// any other program.
fn write_uninstall_record(directory: &Path, version: &str) -> Result<(), String> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_WRITE};
    use winreg::RegKey;

    let app = directory.join(APP_EXE);
    let uninstaller = directory.join(UNINSTALLER);
    let key = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(UNINSTALL_KEY, KEY_WRITE)
        .or_else(|_| {
            RegKey::predef(HKEY_LOCAL_MACHINE)
                .create_subkey(UNINSTALL_KEY)
                .map(|(key, _)| key)
        })
        .map_err(|error| error.to_string())?;
    let quoted = format!("\"{}\"", uninstaller.to_string_lossy());
    let values: Vec<(&str, String)> = vec![
        ("DisplayName", format!("{PRODUCT} — VPN для Windows")),
        ("DisplayVersion", version.to_string()),
        ("Publisher", PRODUCT.to_string()),
        ("InstallLocation", directory.to_string_lossy().to_string()),
        ("DisplayIcon", app.to_string_lossy().to_string()),
        ("UninstallString", format!("{quoted} --uninstall")),
        (
            "QuietUninstallString",
            format!("{quoted} --uninstall --silent"),
        ),
    ];
    for (name, value) in values {
        key.set_value(name, &value)
            .map_err(|error| error.to_string())?;
    }
    key.set_value(
        "EstimatedSize",
        &((directory_size(directory) / 1024) as u32),
    )
    .map_err(|error| error.to_string())?;
    key.set_value("NoModify", &1u32)
        .map_err(|error| error.to_string())?;
    key.set_value("NoRepair", &1u32)
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn remove_uninstall_record() {
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let _ = RegKey::predef(HKEY_LOCAL_MACHINE).delete_subkey_all(UNINSTALL_KEY);
}

/// Moves every staged file into place. A file that cannot be replaced is
/// reported by name instead of leaving a silent half-update.
fn move_into_place(staging: &Path, destination: &Path) -> Result<(), String> {
    let entries = std::fs::read_dir(staging).map_err(|error| error.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        let target = destination.join(entry.file_name());
        let meta = entry.metadata().map_err(|error| error.to_string())?;
        if meta.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            move_into_place(&path, &target)?;
            let _ = std::fs::remove_dir(&path);
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        for attempt in 0..24 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(150));
            }
            if std::fs::rename(&path, &target).is_ok() {
                break;
            }
        }
        if path.exists() {
            return Err(format!(
                "Не удалось заменить файл {}. Закройте ByMeVPN и запустите установку снова.",
                entry.file_name().to_string_lossy()
            ));
        }
    }
    Ok(())
}

/// Installs or upgrades into `directory`.
pub fn install(
    payload: &Payload,
    directory: &Path,
    parent_pid: Option<u32>,
    report: Report<'_>,
) -> Result<(), String> {
    log(&format!(
        "install {} into {}",
        payload.version,
        directory.display()
    ));
    report(Stage::Closing, Stage::Closing.ru().to_string(), 4);
    wait_for_application(parent_pid);
    stop_service(directory);
    std::fs::create_dir_all(directory)
        .map_err(|_| "Windows не разрешила записать файлы приложения.".to_string())?;

    // The staged copy lives inside the installation folder, so both parts of the
    // file move are on one volume and a rename never needs a copy.
    let staging = directory.join(".setup-staging");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|error| error.to_string())?;
    let extract = payload.extract(&staging, &mut |written, total| {
        let share = if total == 0 {
            0.0
        } else {
            written as f64 / total as f64
        };
        report(
            Stage::Files,
            format!("Распаковываем файлы… {}%", (share * 100.0) as u32),
            8 + (share * 64.0) as u8,
        );
    });
    if let Err(problem) = extract {
        log(&format!("unpack failed: {problem}"));
        let _ = std::fs::remove_dir_all(&staging);
        return Err(problem);
    }

    report(Stage::Files, "Заменяем файлы…".to_string(), 74);
    let moved = move_into_place(&staging, directory);
    let _ = std::fs::remove_dir_all(&staging);
    if let Err(problem) = &moved {
        log(&format!("replace failed: {problem}"));
    }
    moved?;

    // A previous version left its own uninstaller; it is replaced by a copy of
    // this executable without the payload, so removal always matches the
    // installed build and costs a few megabytes instead of the whole setup.
    payload.copy_image_without_payload(&directory.join(UNINSTALLER))?;

    report(Stage::Service, Stage::Service.ru().to_string(), 82);
    install_service(directory)?;

    report(Stage::Shortcuts, Stage::Shortcuts.ru().to_string(), 90);
    if let Err(problem) = create_shortcuts(directory) {
        // A shortcut that Windows refuses must not undo a correct installation;
        // the app is started from its own menu entry or from the Start menu.
        log(&format!("shortcuts: {problem}"));
    }

    report(Stage::Register, Stage::Register.ru().to_string(), 95);
    if let Err(problem) = write_uninstall_record(directory, &payload.version) {
        log(&format!("uninstall record: {problem}"));
    }

    log("install complete");
    report(Stage::Starting, Stage::Starting.ru().to_string(), 99);
    Ok(())
}

/// Starts the installed application as the signed-in user.
///
/// This process is elevated and must not hand its rights to the VPN window, so
/// the shell starts the app instead: `explorer.exe` runs with the normal user
/// token and creates the new process with it.
pub fn launch(directory: &Path) -> bool {
    let app = directory.join(APP_EXE);
    if !app.exists() {
        return false;
    }
    let mut command = Command::new("explorer.exe");
    command.arg(&app);
    hidden(&mut command);
    command.spawn().is_ok()
}

/// Removes the application, its service, its shortcuts and its record.
/// A running program cannot delete the folder that holds it, so a copy of this
/// executable in the temporary folder waits and removes the whole folder.
fn schedule_self_cleanup(directory: &Path) {
    let own = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            log(&format!("cleanup: {error}"));
            return;
        }
    };
    let helper = std::env::temp_dir().join(format!("bymevpn-cleanup-{}.exe", std::process::id()));
    if let Err(error) = std::fs::copy(&own, &helper) {
        log(&format!("cleanup copy: {error}"));
        return;
    }
    let mut command = Command::new(&helper);
    command.arg("--cleanup").arg(directory);
    hidden(&mut command);
    match command.spawn() {
        Ok(_) => log("cleanup scheduled"),
        Err(error) => log(&format!("cleanup start: {error}")),
    }
}

/// Deletes a file once this process has exited.
pub fn remove_file_soon(path: &Path) {
    let mut command = Command::new("cmd.exe");
    command.args([
        "/C",
        &format!(
            "ping -n 2 127.0.0.1 > nul & del /f /q \"{}\"",
            path.to_string_lossy()
        ),
    ]);
    hidden(&mut command);
    let _ = command.spawn();
}

/// Removes what the installation wrote, except this executable, which the
/// shell deletes with its folder after the process exits.
fn clear_directory(directory: &Path) -> Result<(), String> {
    if !directory.join(UNINSTALLER).exists() && !directory.join(APP_EXE).exists() {
        return Err(format!(
            "{} is not an installed ByMeVPN folder",
            directory.display()
        ));
    }
    let own = std::env::current_exe().ok();
    let entries = std::fs::read_dir(directory).map_err(|error| error.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        if own.as_deref() == Some(path.as_path()) {
            continue;
        }
        let result = if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            std::fs::remove_file(&path)
        };
        if let Err(error) = result {
            return Err(format!("{}: {error}", path.display()));
        }
    }
    Ok(())
}

pub fn uninstall(directory: &Path, report: Report<'_>) -> Result<(), String> {
    report(Stage::Closing, Stage::Closing.ru().to_string(), 6);
    wait_for_application(None);

    let binary = directory.join("service").join(SERVICE_EXE);
    if binary.exists() {
        let _ = run(&binary, &["--uninstall"]);
    }
    let sc = system_tool("sc.exe");
    let _ = run(&sc, &["stop", SERVICE_NAME]);
    std::thread::sleep(Duration::from_millis(700));
    let _ = run(&sc, &["delete", SERVICE_NAME]);

    log(&format!("uninstall {}", directory.display()));
    report(Stage::Removing, Stage::Removing.ru().to_string(), 45);
    remove_shortcuts();
    remove_uninstall_record();

    // Everything except this executable goes now; the shell then removes the
    // folder itself once this process has exited, and keeps retrying while a
    // just stopped service or a scanner still holds one of the files.
    if let Err(problem) = clear_directory(directory) {
        log(&format!("uninstall could not clear {problem}"));
    }
    schedule_self_cleanup(directory);
    report(Stage::Done, "ByMeVPN удалён.".to_string(), 100);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_install_directory_is_under_program_files() {
        let directory = default_dir();
        assert!(directory.ends_with(PRODUCT));
    }

    #[test]
    fn a_path_with_an_apostrophe_is_quoted_for_powershell() {
        let quoted = ps_quote(Path::new(r"C:\It's\ByMeVPN"));
        assert_eq!(quoted, r"'C:\It''s\ByMeVPN'");
    }
}
