//! Service lifecycle: SCM registration, recovery actions, start/stop and the
//! command line used by the installer.
//!
//! The service runs as LocalSystem because creating WFP objects, reading the
//! routing table and configuring adapter DNS are privileged operations. It
//! holds no other privilege: it never executes a client-supplied program,
//! never opens a network listener and never impersonates the caller.

use std::ffi::OsString;
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use windows_service::service::{
    ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_dispatcher;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Services as sc;

use crate::ipc::client::ServiceClient;
use crate::killswitch::plan::{Family, Policy, Rule, RuleKind, WEIGHT_BLOCK_ALL};
use crate::logging;
use crate::protocol::{Command, StatusReport};
use crate::runtime::RuntimeHost;
use crate::wfp::Engine;

/// File next to the service state that pins the installed client executable.
const POLICY_FILE: &str = "service-policy.json";
/// Address range reserved for documentation. The WFP self test blocks only
/// this range, so running it on a CI runner cannot cut real connectivity.
const TEST_NET: &str = "203.0.113.7";
/// `DELETE` standard access right for a service object.
const DELETE_ACCESS: u32 = 0x0001_0000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ServicePolicy {
    /// Full path of the only client executable allowed to talk to the pipe.
    client_image: Option<String>,
    /// SHA-256 of that executable as the installer measured it. A standard
    /// user can write to their own profile, so the path alone is not an
    /// identity; without a recorded hash nothing is trusted.
    #[serde(default)]
    client_sha256: Option<String>,
}

impl ServicePolicy {
    fn client_path(&self) -> PathBuf {
        self.client_image
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(default_client_path)
    }

    fn client_hash(&self) -> String {
        self.client_sha256.clone().unwrap_or_default()
    }
}

fn default_client_path() -> PathBuf {
    let base = std::env::var_os("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    base.join("ByMeVPN").join("ByMeVPN.exe")
}

fn policy_path() -> PathBuf {
    crate::audit::data_dir().join(POLICY_FILE)
}

/// The trusted client, re-read whenever the file changes.
///
/// The installer rewrites this file on every update, because the client image
/// itself changed. A service that read it once at startup kept rejecting the
/// new client until the machine restarted; caching by modification time makes
/// an update take effect on the next connection.
pub struct ClientPolicy {
    path: PathBuf,
    cached: Mutex<Option<(SystemTime, u64, PathBuf, String)>>,
}

impl ClientPolicy {
    /// Creates a policy reader for the service data directory.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            path: policy_path(),
            cached: Mutex::new(None),
        })
    }

    /// The recorded client path and hash, reloaded when the file changed.
    pub fn current(&self) -> (PathBuf, String) {
        let stamp = std::fs::metadata(&self.path)
            .ok()
            .and_then(|meta| meta.modified().ok().map(|time| (time, meta.len())));
        if let (Some((modified, len)), Ok(cache)) = (stamp, self.cached.lock()) {
            if let Some((cached_at, cached_len, image, hash)) = cache.as_ref() {
                if *cached_at == modified && *cached_len == len {
                    return (image.clone(), hash.clone());
                }
            }
        }
        let policy = read_policy();
        let result = (policy.client_path(), policy.client_hash());
        if let (Some((modified, len)), Ok(mut cache)) = (stamp, self.cached.lock()) {
            *cache = Some((modified, len, result.0.clone(), result.1.clone()));
            logging::record("service", logging::Level::Info, "policy-loaded", "");
        }
        result
    }
}

fn read_policy() -> ServicePolicy {
    std::fs::read(policy_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<ServicePolicy>(&bytes).ok())
        .unwrap_or_default()
}

/// Records which client the service may trust. Called only by the elevated
/// installer.
pub fn write_policy(client: &Path) -> Result<(), String> {
    let hash = crate::tunnel::integrity::hash_file(client)
        .map_err(|_| "Не удалось проверить приложение при установке.".to_string())?;
    let policy = ServicePolicy {
        client_image: Some(client.to_string_lossy().to_string()),
        client_sha256: Some(hash),
    };
    let path = policy_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|_| "Не удалось создать папку службы.".to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(&policy)
        .map_err(|_| "Не удалось сохранить настройки службы.".to_string())?;
    std::fs::write(&path, bytes).map_err(|_| "Не удалось сохранить настройки службы.".to_string())
}

windows_service::define_windows_service!(ffi_service_main, service_main);

/// Runs the process as the service. Called when the SCM starts the binary.
pub fn run() -> windows_service::Result<()> {
    service_dispatcher::start(crate::SERVICE_NAME, ffi_service_main)
}

fn service_main(_arguments: Vec<OsString>) {
    let _ = run_service();
}

fn run_service() -> windows_service::Result<()> {
    crate::audit::init();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_for_handler = Arc::clone(&stop);
    let status_handle =
        service_control_handler::register(crate::SERVICE_NAME, move |control| match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                stop_for_handler.store(true, Ordering::SeqCst);
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        })?;
    status_handle.set_service_status(status(ServiceState::Running))?;

    // The privileged runtime can legitimately fail to build at boot (the
    // Filtering Platform depends on BFE and on the filter engine). Exiting here
    // was what turned "WFP is not ready yet" into "the service is not
    // installed": the pipe disappeared and the app asked the user to reinstall.
    // The host keeps the service alive, answers status with the real reason and
    // retries in the background.
    let host = RuntimeHost::new();
    if let Err(problem) = host.runtime() {
        crate::audit::line(&format!("runtime start failed: {}", problem.code));
    }
    let policy = ClientPolicy::new();

    let ipc_stop = Arc::clone(&stop);
    let ipc_host = Arc::clone(&host);
    let ipc_policy = Arc::clone(&policy);
    let ipc = thread::spawn(move || {
        crate::ipc::server::serve(ipc_stop, ipc_host, ipc_policy);
    });

    let watchdog_stop = Arc::clone(&stop);
    let watchdog_host = Arc::clone(&host);
    let watchdog = thread::spawn(move || {
        while !watchdog_stop.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_secs(5));
            if watchdog_stop.load(Ordering::SeqCst) {
                break;
            }
            watchdog_host.reconcile();
        }
    });

    while !stop.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(200));
    }

    // The pipe thread wakes on its accept timeout; the watchdog on its tick.
    let _ = ipc.join();
    let _ = watchdog.join();
    // A stopped service has no tunnel, so it stops the core and releases the
    // filters instead of leaving the machine in a protected-but-disconnected
    // state. Wintun adapters are removed with the process.
    host.shutdown();
    crate::audit::line("service stopped");
    status_handle.set_service_status(status(ServiceState::Stopped))?;
    Ok(())
}

fn status(state: ServiceState) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::from_secs(10),
        process_id: None,
    }
}

/// Registers or updates the service and starts it.
///
/// `engine` is the directory the installer copied the verified VPN core into;
/// the service republishes it under its own protected directory. An installer
/// that omits it leaves the service installed but without an engine, which the
/// status report says honestly instead of pretending to be ready.
pub fn install(client: Option<PathBuf>, engine: Option<PathBuf>) -> Result<(), String> {
    let client = client.unwrap_or_else(default_client_path);
    let exe = std::env::current_exe()
        .map_err(|_| "Не удалось определить расположение службы.".to_string())?;
    let command = format!("\"{}\"", exe.display());

    // Stop the running instance before its binary and engine are replaced. An
    // installer that overwrites them under a live service leaves the old image
    // running, which is how an update used to end with a client the service no
    // longer trusted.
    stop_running_service();

    // Publish the verified engine. A failure here is recorded and the service
    // is still registered: an installed service that reports "components are
    // missing" is diagnosable and repairable, while a missing service only
    // produces "reinstall the app".
    if let Some(directory) = engine {
        if let Err(message) = crate::tunnel::install::install_engine(&directory) {
            logging::record_code(
                "service",
                logging::Level::Error,
                "engine-publish-failed",
                "ENGINE_BINARY_MISSING",
                &message,
            );
        }
    }

    // Write the pinned client path and hash before the service starts,
    // otherwise it reads the default path on its first tick and refuses the
    // real client.
    write_policy(&client)?;

    unsafe {
        let manager = sc::OpenSCManagerW(
            std::ptr::null(),
            std::ptr::null(),
            sc::SC_MANAGER_ALL_ACCESS,
        );
        if manager.is_null() {
            return Err(
                "Не удалось открыть службы Windows. Запустите установку от имени администратора."
                    .to_string(),
            );
        }
        let name = wide(crate::SERVICE_NAME);
        let display = wide(crate::SERVICE_DISPLAY_NAME);
        let command_w = wide(&command);
        let mut handle = sc::OpenServiceW(manager, name.as_ptr(), sc::SERVICE_ALL_ACCESS);
        let mut created = false;
        if handle.is_null() {
            handle = sc::CreateServiceW(
                manager,
                name.as_ptr(),
                display.as_ptr(),
                sc::SERVICE_ALL_ACCESS,
                sc::SERVICE_WIN32_OWN_PROCESS,
                sc::SERVICE_AUTO_START,
                sc::SERVICE_ERROR_NORMAL,
                command_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            );
            created = true;
        }
        if handle.is_null() {
            sc::CloseServiceHandle(manager);
            return Err("Не удалось создать службу защиты.".to_string());
        }
        if !created {
            let ok = sc::ChangeServiceConfigW(
                handle,
                sc::SERVICE_NO_CHANGE,
                sc::SERVICE_NO_CHANGE,
                sc::SERVICE_NO_CHANGE,
                command_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                display.as_ptr(),
            );
            if ok == 0 {
                sc::CloseServiceHandle(handle);
                sc::CloseServiceHandle(manager);
                return Err("Не удалось обновить службу защиты.".to_string());
            }
        }
        set_description(handle);
        set_recovery(handle);
        sc::CloseServiceHandle(handle);
        // The desktop client runs as a standard user and must be able to start
        // its own protection after a reboot, a crash or an update, without an
        // elevation prompt. Starting this service grants no new rights: it only
        // runs the fixed, signed-by-hash engine the service itself verified.
        grant_start_to_users();
        let handle = sc::OpenServiceW(manager, name.as_ptr(), sc::SERVICE_START);
        let started = if handle.is_null() {
            0
        } else {
            sc::StartServiceW(handle, 0, std::ptr::null())
        };
        if started == 0 {
            let error = windows_sys::Win32::Foundation::GetLastError();
            // 1056 = ERROR_SERVICE_ALREADY_RUNNING
            if error != 1056 {
                crate::audit::line(&format!("service start failed: {error}"));
                logging::record_code(
                    "service",
                    logging::Level::Error,
                    "service-start-failed",
                    "SERVICE_START_REFUSED",
                    &format!("win32 {error}"),
                );
            }
        }
        sc::CloseServiceHandle(handle);
        sc::CloseServiceHandle(manager);
    }
    crate::audit::line("service installed");
    Ok(())
}

/// Stops and removes the service, then removes our WFP objects.
pub fn uninstall() -> Result<(), String> {
    // Removing the filters first means a failed service deletion cannot leave
    // the machine without internet.
    purge_filters();

    unsafe {
        let manager =
            sc::OpenSCManagerW(std::ptr::null(), std::ptr::null(), sc::SC_MANAGER_CONNECT);
        if manager.is_null() {
            return Err("Не удалось открыть службы Windows.".to_string());
        }
        let name = wide(crate::SERVICE_NAME);
        let handle = sc::OpenServiceW(
            manager,
            name.as_ptr(),
            sc::SERVICE_STOP | sc::SERVICE_QUERY_STATUS | DELETE_ACCESS,
        );
        if handle.is_null() {
            sc::CloseServiceHandle(manager);
            let _ = std::fs::remove_file(policy_path());
            return Ok(());
        }
        let mut status: sc::SERVICE_STATUS = std::mem::zeroed();
        sc::ControlService(handle, sc::SERVICE_CONTROL_STOP, &mut status);
        for _ in 0..40 {
            let mut process_status: sc::SERVICE_STATUS_PROCESS = std::mem::zeroed();
            let mut needed = 0u32;
            let ok = sc::QueryServiceStatusEx(
                handle,
                sc::SC_STATUS_PROCESS_INFO,
                &mut process_status as *mut _ as *mut u8,
                std::mem::size_of::<sc::SERVICE_STATUS_PROCESS>() as u32,
                &mut needed,
            );
            if ok == 0 || process_status.dwCurrentState == sc::SERVICE_STOPPED {
                break;
            }
            thread::sleep(Duration::from_millis(250));
        }
        let deleted = sc::DeleteService(handle);
        let error = windows_sys::Win32::Foundation::GetLastError();
        sc::CloseServiceHandle(handle);
        sc::CloseServiceHandle(manager);
        if deleted == 0 && error != ERROR_SUCCESS && error != 1060 {
            return Err("Не удалось удалить службу защиты.".to_string());
        }
    }
    let _ = std::fs::remove_file(policy_path());
    crate::tunnel::install::remove_engine();
    crate::audit::line("service uninstalled");
    Ok(())
}

/// Service DACL: the Windows defaults plus `SERVICE_START` for interactive
/// users, so the unelevated client can start protection after a reboot or an
/// update. Stop, configuration and delete remain administrators-only.
const SERVICE_SDDL: &str = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)(A;;CCLCSWLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)(A;;RP;;;IU)S:(AU;FA;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;WD)";

fn sc_exe() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
        .join("System32")
        .join("sc.exe")
}

/// Stops the service and waits for it to really stop.
///
/// Best effort by design: this runs during install and update, where the
/// service may not exist yet or may already be stopped.
fn stop_running_service() {
    let _ = std::process::Command::new(sc_exe())
        .args(["stop", crate::SERVICE_NAME])
        .output();
    for _ in 0..40 {
        if !service_state_running() {
            return;
        }
        thread::sleep(Duration::from_millis(250));
    }
    logging::record(
        "service",
        logging::Level::Warn,
        "service-stop-timeout",
        "служба не остановилась вовремя",
    );
}

/// True when the service exists and reports `RUNNING`.
pub fn service_state_running() -> bool {
    unsafe {
        let manager =
            sc::OpenSCManagerW(std::ptr::null(), std::ptr::null(), sc::SC_MANAGER_CONNECT);
        if manager.is_null() {
            return false;
        }
        let mut status: sc::SERVICE_STATUS = std::mem::zeroed();
        let handle = sc::OpenServiceW(
            manager,
            wide(crate::SERVICE_NAME).as_ptr(),
            sc::SERVICE_QUERY_STATUS,
        );
        let running = !handle.is_null()
            && sc::QueryServiceStatus(handle, &mut status) != 0
            && status.dwCurrentState == sc::SERVICE_RUNNING;
        if !handle.is_null() {
            sc::CloseServiceHandle(handle);
        }
        sc::CloseServiceHandle(manager);
        running
    }
}

/// Grants interactive users the right to start this service.
fn grant_start_to_users() {
    let output = std::process::Command::new(sc_exe())
        .args(["sdset", crate::SERVICE_NAME, SERVICE_SDDL])
        .output();
    match output {
        Ok(output) if output.status.success() => {
            logging::record("service", logging::Level::Info, "service-sddl-set", "");
        }
        Ok(output) => logging::record(
            "service",
            logging::Level::Warn,
            "service-sddl-failed",
            &format!("exit {:?}", output.status.code()),
        ),
        Err(error) => logging::record(
            "service",
            logging::Level::Warn,
            "service-sddl-failed",
            &format!("{:?}", error.kind()),
        ),
    }
}

/// Repair entry point: re-publish the engine, re-record the client, restart
/// the service and prove it answers.
///
/// This is what the installer, the updater and a "repair" action all call, so
/// there is one way back to a working installation instead of three that drift
/// apart.
pub fn repair(client: Option<PathBuf>, engine: Option<PathBuf>) -> Result<String, String> {
    install(client, engine)?;
    // Verification deliberately uses the Service Control Manager and the
    // published engine instead of the pipe: the repair binary is not the
    // desktop client, so the service would (correctly) refuse it as a caller.
    // The client proves IPC itself the moment the app starts.
    for _ in 0..40 {
        if service_state_running() && crate::tunnel::install::engine_ready() {
            logging::record(
                "service",
                logging::Level::Info,
                "repair-verified",
                &format!("version={}", crate::VERSION),
            );
            return Ok(format!("service {} running, engine ready", crate::VERSION));
        }
        thread::sleep(Duration::from_millis(250));
    }
    let running = service_state_running();
    let engine_ready = crate::tunnel::install::engine_ready();
    Err(format!(
        "служба не готова после установки: running={running} engine={engine_ready}"
    ))
}

/// True when the service registration exists at all.
pub fn service_installed() -> bool {
    unsafe {
        let manager =
            sc::OpenSCManagerW(std::ptr::null(), std::ptr::null(), sc::SC_MANAGER_CONNECT);
        if manager.is_null() {
            return false;
        }
        let handle = sc::OpenServiceW(
            manager,
            wide(crate::SERVICE_NAME).as_ptr(),
            sc::SERVICE_QUERY_STATUS,
        );
        let exists = !handle.is_null();
        if exists {
            sc::CloseServiceHandle(handle);
        }
        sc::CloseServiceHandle(manager);
        exists
    }
}

unsafe fn set_description(handle: *mut core::ffi::c_void) {
    let mut text = wide("Защищает трафик ByMeVPN и блокирует обход туннеля.");
    let description = sc::SERVICE_DESCRIPTIONW {
        lpDescription: text.as_mut_ptr(),
    };
    sc::ChangeServiceConfig2W(
        handle,
        sc::SERVICE_CONFIG_DESCRIPTION,
        &description as *const _ as *mut core::ffi::c_void,
    );
}

unsafe fn set_recovery(handle: *mut core::ffi::c_void) {
    let mut actions = [
        sc::SC_ACTION {
            Type: sc::SC_ACTION_RESTART,
            Delay: 5_000,
        },
        sc::SC_ACTION {
            Type: sc::SC_ACTION_RESTART,
            Delay: 15_000,
        },
        sc::SC_ACTION {
            Type: sc::SC_ACTION_RESTART,
            Delay: 60_000,
        },
    ];
    let mut failure = sc::SERVICE_FAILURE_ACTIONSW {
        dwResetPeriod: 86_400,
        lpRebootMsg: std::ptr::null_mut(),
        lpCommand: std::ptr::null_mut(),
        cActions: actions.len() as u32,
        lpsaActions: actions.as_mut_ptr(),
    };
    sc::ChangeServiceConfig2W(
        handle,
        sc::SERVICE_CONFIG_FAILURE_ACTIONS,
        &mut failure as *mut _ as *mut core::ffi::c_void,
    );
}

/// VPN engine self test, for CI and for a support "проверить компоненты" run.
///
/// Proves the three things that can silently rot: the service directory holds
/// binaries with the pinned hashes, a tampered copy is refused, and a child
/// process is really terminated by the supervision path. The configuration
/// builder is exercised too, so a release cannot ship an engine that refuses
/// every real session.
pub fn tunnel_selftest() -> Result<Vec<String>, String> {
    let mut report = Vec::new();
    let directory = crate::tunnel::install::engine_dir();
    let ready = crate::tunnel::install::engine_ready();
    report.push(format!("engine_ready={ready}"));
    if !ready {
        return Err("engine binaries are missing or do not match the pinned hashes".to_string());
    }

    // A tampered copy must never verify, even when every name is correct.
    let tampered = std::env::temp_dir().join(format!("bymevpn-tamper-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tampered);
    std::fs::create_dir_all(&tampered).map_err(|error| format!("tamper dir: {error}"))?;
    for name in crate::tunnel::integrity::engine_files() {
        std::fs::copy(directory.join(name), tampered.join(name))
            .map_err(|error| format!("tamper copy: {error}"))?;
    }
    let mut bytes = std::fs::read(tampered.join(crate::tunnel::pins::XRAY_FILE))
        .map_err(|error| format!("tamper read: {error}"))?;
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(tampered.join(crate::tunnel::pins::XRAY_FILE), bytes)
        .map_err(|error| format!("tamper write: {error}"))?;
    let refused = crate::tunnel::integrity::verify_engine_dir(&tampered).is_err();
    report.push(format!("tampered_engine_refused={refused}"));
    let _ = std::fs::remove_dir_all(&tampered);
    if !refused {
        return Err("a modified core was accepted".to_string());
    }

    // Process supervision: the core must not survive the service.
    let log_path =
        std::env::temp_dir().join(format!("bymevpn-selftest-{}.log", std::process::id()));
    let log = std::fs::File::create(&log_path).map_err(|error| format!("log: {error}"))?;
    let mut child = crate::tunnel::process::ManagedChild::spawn(
        std::path::Path::new(r"C:\Windows\System32\ping.exe"),
        &["-n", "30", "127.0.0.1"],
        &std::env::temp_dir(),
        Some(&log),
    )?;
    let started = child.running();
    child.stop(Duration::from_secs(5));
    let stopped = !child.running();
    report.push(format!("child_started={started} child_stopped={stopped}"));
    let _ = std::fs::remove_file(&log_path);
    if !started || !stopped {
        return Err("process supervision did not stop the child".to_string());
    }

    // The builder must accept a realistic session and produce both documents.
    let spec = selftest_spec();
    let prepared =
        crate::tunnel::spec::prepare(&spec).map_err(|error| format!("config builder: {error}"))?;
    let inbounds = prepared
        .config
        .get("inbounds")
        .and_then(|value| value.as_array())
        .map(|value| value.len())
        .unwrap_or(0);
    let preflight_inbounds = prepared
        .preflight
        .get("inbounds")
        .and_then(|value| value.as_array())
        .map(|value| value.len())
        .unwrap_or(0);
    report.push(format!(
        "config_inbounds={inbounds} preflight_inbounds={preflight_inbounds}"
    ));
    if inbounds != 2 || preflight_inbounds != 1 {
        return Err("config builder produced an unexpected document".to_string());
    }

    Ok(report)
}

/// Deterministic session used by the self test. Not a real endpoint: the self
/// test never opens a connection, it only builds documents.
fn selftest_spec() -> crate::protocol::TunnelSpec {
    crate::protocol::TunnelSpec {
        endpoint_host: TEST_NET.to_string(),
        endpoint_port: 443,
        bypass_ru: true,
        ad_block: "none".to_string(),
        dns_mode: "cloudflare".to_string(),
        quic_block: true,
        split_apps: Vec::new(),
        session: serde_json::json!({
            "protocol": "vless",
            "server": TEST_NET,
            "port": 443,
            "uuid": "11111111-1111-4111-8111-111111111111",
            "security": "reality",
            "network": "tcp",
            "server_name": "example.com",
            "public_key": "SBX7n2hbtMbjO9M7C7C0W2G05gqMCJUQ9mS9nDqO3Sk",
            "short_id": "ab12"
        }),
        probe_port: 40_001,
        probe_password: "0123456789abcdef0123456789abcdef".to_string(),
        kill_switch: false,
    }
}

/// Deletes every WFP object this provider owns, and nothing else.
pub fn purge_filters() {
    match Engine::open() {
        Ok(engine) => match engine.remove_all_own() {
            Ok(removed) => crate::audit::line(&format!("purged {removed} filters")),
            Err(error) => crate::audit::line(&format!("purge failed: {error:?}")),
        },
        Err(error) => crate::audit::line(&format!("purge engine failed: {error:?}")),
    }
}

/// WFP integration self test.
///
/// Proves enforcement on sockets this process owns: a loopback listener is
/// reachable, then a real filter installed through the real engine and
/// transaction path denies the same connection, then removal restores it. A
/// loopback target keeps the host's own connectivity untouched, and the
/// allow -> deny -> allow sequence separates "our filter works" from "the
/// target simply was not reachable". IPv4 and IPv6 are each checked on their
/// own family so a fix for one cannot hide a hole in the other.
pub fn wfp_selftest() -> Result<Vec<String>, String> {
    let mut report = Vec::new();
    let engine = Engine::open().map_err(|error| format!("engine: {error:?}"))?;
    let foreign_before = engine
        .count_all()
        .map_err(|error| format!("count: {error:?}"))?
        .saturating_sub(engine.count_own().unwrap_or(0));
    report.push(format!("foreign_filters_before={foreign_before}"));

    let mut failure = None;
    if let Err(error) = loopback_check(&engine, Family::V4, &mut report) {
        failure = Some(error);
    }
    if failure.is_none() {
        if let Err(error) = loopback_check(&engine, Family::V6, &mut report) {
            failure = Some(error);
        }
    }

    let left = engine.count_own().unwrap_or(u32::MAX);
    let foreign_after = engine
        .count_all()
        .map_err(|error| format!("count: {error:?}"))?
        .saturating_sub(left);
    report.push(format!("own_after_remove={left}"));
    report.push(format!("foreign_filters_after={foreign_after}"));

    let verdict = match failure {
        Some(error) => Err(error),
        None if left != 0 => Err("filters left behind".to_string()),
        None if foreign_before != foreign_after => Err("foreign filter count changed".to_string()),
        None => Ok(report.clone()),
    };
    if verdict.is_err() {
        eprintln!("wfp-selftest report:");
        for line in &report {
            eprintln!("  {line}");
        }
    }
    verdict
}

/// Runs one allow -> deny -> allow cycle for a single address family.
fn loopback_check(engine: &Engine, family: Family, report: &mut Vec<String>) -> Result<(), String> {
    let label = family.as_str();
    let bind = match family {
        Family::V4 => "127.0.0.1:0",
        Family::V6 => "[::1]:0",
    };
    let address = match family {
        Family::V4 => IpAddr::from([127, 0, 0, 1]),
        Family::V6 => IpAddr::from([0u16, 0, 0, 0, 0, 0, 0, 1]),
    };
    let listener = match std::net::TcpListener::bind(bind) {
        Ok(listener) => listener,
        Err(error) => {
            // A runner without IPv6 cannot exercise the v6 path; say so instead
            // of pretending it passed.
            report.push(format!("{label}_listener=unavailable ({error})"));
            return Ok(());
        }
    };
    let port = listener
        .local_addr()
        .map_err(|error| format!("{label}_listener: {error}"))?
        .port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            drop(stream);
        }
    });
    let target = SocketAddr::new(address, port);

    let before = probe_addr(target);
    report.push(format!("{label}_before={before}"));

    let plan = vec![Rule {
        id: format!("selftest-{label}-loopback-block"),
        kind: RuleKind::BlockAll,
        family,
        weight: WEIGHT_BLOCK_ALL,
        address: Some(address),
    }];
    let policy = Policy::default();
    engine
        .install(&policy, &plan)
        .map_err(|error| format!("{label}_install: {error:?}"))?;
    let evidence = engine
        .verify(&plan)
        .map_err(|error| format!("{label}_verify: {error:?}"))?;
    report.push(format!(
        "{label}_installed={} expected={} verified={}",
        evidence.installed, evidence.expected, evidence.verified
    ));
    if !evidence.verified {
        let _ = engine.remove_all_own();
        return Err(format!("{label} verify mismatch"));
    }

    let blocked = probe_addr(target);
    report.push(format!("{label}_blocked={blocked}"));

    engine
        .remove_all_own()
        .map_err(|error| format!("{label}_remove: {error:?}"))?;
    let after = probe_addr(target);
    report.push(format!("{label}_after={after}"));

    if before != "connected" {
        return Err(format!("{label} baseline not connected ({before})"));
    }
    if blocked != "denied" {
        return Err(format!("{label} not blocked ({blocked})"));
    }
    if after == "denied" {
        return Err(format!("{label} block survived removal"));
    }
    Ok(())
}

fn probe_addr(address: SocketAddr) -> String {
    match TcpStream::connect_timeout(&address, Duration::from_millis(1500)) {
        Ok(_) => "connected".to_string(),
        Err(error) => match error.kind() {
            std::io::ErrorKind::PermissionDenied => "denied".to_string(),
            std::io::ErrorKind::TimedOut => "timeout".to_string(),
            std::io::ErrorKind::ConnectionRefused => "refused".to_string(),
            _ => format!("{:?}", error.kind()).to_lowercase(),
        },
    }
}

/// Exercises the typed IPC path and proves Kill Switch fails closed when no
/// real tunnel is active. The dedicated --wfp-selftest separately installs,
/// enumerates, verifies and removes real kernel filters; this test must never
/// block the CI machine's network without a running tunnel.
pub fn ipc_selftest() -> Result<Vec<String>, String> {
    let mut report = Vec::new();
    let mut client = ServiceClient::connect().map_err(|error| error.to_string())?;
    let initial = client.status().map_err(|error| error.to_string())?;
    report.push(format!("version={}", initial.service_version));
    report.push(format!("initial_state={}", initial.kill_switch.state));

    let endpoint = client
        .call(Command::EndpointSet {
            host: TEST_NET.to_string(),
            port: 443,
        })
        .map_err(|error| format!("endpoint: {error}"))?;
    let endpoint_addresses = endpoint
        .as_ref()
        .map(|status| status.network.endpoint_addresses)
        .unwrap_or_default();
    report.push(format!("endpoint_addresses={endpoint_addresses}"));

    // An endpoint address alone is not proof of an active TUN. Enabling must
    // be rejected until Tunnel::start has prepared and verified a real tunnel.
    let rejected = client
        .call(Command::KillSwitchSet { enabled: true })
        .is_err();
    let after_rejection = client.status().map_err(|error| error.to_string())?;
    let still_disabled = after_rejection.kill_switch.state == "disabled"
        && !after_rejection.kill_switch.requested
        && after_rejection.filters.installed == 0;
    report.push(format!(
        "arm_without_tunnel_refused={rejected} still_disabled={still_disabled}"
    ));

    // Keep cleanup idempotent and verify the IPC command can release any stale
    // owned filters from a previous test/installation.
    let disarmed = client
        .call(Command::KillSwitchSet { enabled: false })
        .map_err(|error| format!("disarm: {error}"))?;
    let after = disarmed
        .as_ref()
        .map(|status| status.kill_switch.state.clone())
        .unwrap_or_default();
    report.push(format!("after_disable={after}"));

    // EndpointSet is part of this test's setup, not persistent service state.
    // Clear it and confirm no remote address exception survives the self-test.
    let cleared = client
        .call(Command::EndpointClear)
        .map_err(|error| format!("endpoint cleanup: {error}"))?;
    let endpoint_clean = cleared
        .as_ref()
        .map(|status| {
            !status.network.endpoint_configured && status.network.endpoint_addresses == 0
        })
        .unwrap_or(false);
    report.push(format!("endpoint_cleared={endpoint_clean}"));

    if !rejected || !still_disabled {
        return Err("Kill Switch was not safely refused without an active VPN tunnel".to_string());
    }
    if after != "disabled" {
        return Err("Kill Switch did not remain disabled after cleanup".to_string());
    }
    if !endpoint_clean {
        return Err("The IPC selftest left an endpoint exception behind".to_string());
    }
    Ok(report)
}

/// Reads status over the pipe without changing anything.
pub fn ipc_status() -> Result<StatusReport, String> {
    let mut client = ServiceClient::connect().map_err(|error| error.to_string())?;
    client.status().map_err(|error| error.to_string())
}

/// Reads the filter set through the same code path the service uses, for CI.
pub fn filter_count() -> Result<(u32, u32), String> {
    let engine = Engine::open().map_err(|error| format!("engine: {error:?}"))?;
    let own = engine
        .count_own()
        .map_err(|error| format!("own: {error:?}"))?;
    let all = engine
        .count_all()
        .map_err(|error| format!("all: {error:?}"))?;
    Ok((own, all))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
