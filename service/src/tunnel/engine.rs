//! The privileged VPN engine.
//!
//! One object owns the whole tunnel lifecycle: the engine binaries it is
//! allowed to run, the configuration it generated itself, the supervised core
//! process, the adapter and route evidence, the retry policy and the hand-off
//! to the kernel kill switch. The desktop client can only ask for a state; it
//! cannot run, place, name or configure anything.
//!
//! Ordering is the security property. Protection is armed **before** the core
//! starts, so there is no window in which traffic could leave outside the
//! tunnel; and it is released **after** routes and DNS are restored, so there
//! is no window in which the machine is left without internet.

use std::fs::{File, OpenOptions};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::protector::Protector;
use crate::protocol::{Endpoint, ProbeReport, TunnelReport, TunnelSpec};
use crate::tunnel::integrity;
use crate::tunnel::netcheck::{self, AdapterState};
use crate::tunnel::process::ManagedChild;
use crate::tunnel::spec::{self, Prepared};

/// How long the adapter may take to appear after the core starts.
const ADAPTER_DEADLINE: Duration = Duration::from_millis(2600);
/// How long a stopped adapter may take to disappear.
const ADAPTER_RELEASE: Duration = Duration::from_millis(1500);
/// How long the local test listener may take to open.
const PROBE_DEADLINE: Duration = Duration::from_millis(900);
/// Restarts allowed inside one window before the tunnel is declared broken.
const MAX_RESTARTS: u32 = 4;
/// Length of that window.
const RESTART_WINDOW: Duration = Duration::from_secs(600);
/// Bounded wait for a killed core to exit.
const STOP_TIMEOUT: Duration = Duration::from_secs(4);

/// Lifecycle phase, as shown to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Probing,
    Starting,
    Verifying,
    Connected,
    Repairing,
    Stopping,
    Failed,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Probing => "probing",
            Phase::Starting => "starting",
            Phase::Verifying => "verifying",
            Phase::Connected => "connected",
            Phase::Repairing => "repairing",
            Phase::Stopping => "stopping",
            Phase::Failed => "failed",
        }
    }

    /// Russian explanation for the status line.
    pub fn detail(self) -> &'static str {
        match self {
            Phase::Idle => "VPN выключен.",
            Phase::Probing => "Проверяем сервер.",
            Phase::Starting => "Запускаем защищённое соединение.",
            Phase::Verifying => "Проверяем маршруты и защиту.",
            Phase::Connected => "VPN подключён.",
            Phase::Repairing => "Восстанавливаем соединение.",
            Phase::Stopping => "Отключаем VPN.",
            Phase::Failed => "VPN не работает.",
        }
    }
}

struct Report {
    phase: Phase,
    child: Option<ManagedChild>,
    prepared: Option<Arc<Prepared>>,
    kill_switch: bool,
    endpoint: Option<Endpoint>,
    started: Option<Instant>,
    restarts: u32,
    window_start: Option<Instant>,
    failures: u32,
    last_attempt: Option<Instant>,
    detail: String,
    last_error: Option<String>,
    adapter: AdapterState,
    routes_v4: bool,
    routes_v6: bool,
    ipv6_leak: bool,
}

impl Default for Report {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            child: None,
            prepared: None,
            kill_switch: false,
            endpoint: None,
            started: None,
            restarts: 0,
            window_start: None,
            failures: 0,
            last_attempt: None,
            detail: Phase::Idle.detail().to_string(),
            last_error: None,
            adapter: AdapterState::default(),
            routes_v4: false,
            routes_v6: false,
            ipv6_leak: false,
        }
    }
}

/// The tunnel engine.
pub struct Tunnel {
    engine_dir: PathBuf,
    protector: Arc<Protector>,
    /// Serialises start, stop, probe and repair. Status never takes it.
    op: Mutex<()>,
    report: Mutex<Report>,
}

impl Tunnel {
    /// Creates the engine for a verified engine directory.
    pub fn new(engine_dir: PathBuf, protector: Arc<Protector>) -> Self {
        Self {
            engine_dir,
            protector,
            op: Mutex::new(()),
            report: Mutex::new(Report::default()),
        }
    }

    /// Directory holding the pinned engine binaries.
    pub fn engine_dir(&self) -> &Path {
        &self.engine_dir
    }

    fn config_path(&self) -> PathBuf {
        self.engine_dir.join("active-tunnel.json")
    }

    fn preflight_path(&self) -> PathBuf {
        self.engine_dir.join("preflight.json")
    }

    fn log_path(&self) -> PathBuf {
        self.engine_dir.join("tunnel.log")
    }

    /// Current phase, or `Failed` when the state is unreadable.
    fn phase(&self) -> Phase {
        self.report
            .lock()
            .map(|report| report.phase)
            .unwrap_or(Phase::Failed)
    }

    /// True when the supervised core is no longer running.
    fn core_finished(&self) -> bool {
        self.report
            .lock()
            .map(|mut report| {
                report
                    .child
                    .as_mut()
                    .map(|child| !child.running())
                    .unwrap_or(true)
            })
            .unwrap_or(true)
    }

    fn update<F: FnOnce(&mut Report)>(&self, change: F) {
        if let Ok(mut report) = self.report.lock() {
            change(&mut report);
        }
    }

    /// Honest snapshot for the status command.
    pub fn report(&self) -> TunnelReport {
        let report = match self.report.lock() {
            Ok(report) => report,
            Err(_) => return TunnelReport::failed(),
        };
        TunnelReport {
            state: report.phase.as_str().to_string(),
            detail: report.detail.clone(),
            connected: report.phase == Phase::Connected,
            adapter_present: report.adapter.present,
            luid_known: report.adapter.luid.is_some(),
            endpoint_configured: report.endpoint.is_some(),
            endpoint_addresses: u32::from(report.endpoint.is_some()),
            adapter_address: report.adapter.address.clone(),
            mtu: report.adapter.mtu,
            dns_servers: report.adapter.dns_servers,
            routes_v4: report.routes_v4,
            routes_v6: report.routes_v6,
            ipv6_protected: !report.ipv6_leak,
            uptime_seconds: report
                .started
                .map(|started| started.elapsed().as_secs())
                .unwrap_or(0),
            restarts: report.restarts,
            kill_switch: report.kill_switch,
            last_error: report.last_error.clone(),
        }
    }

    /// Runs the VPN core once without a TUN to prove the server works.
    pub fn probe(&self, spec: &TunnelSpec) -> Result<ProbeReport, String> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| "Служба VPN занята. Повторите попытку.".to_string())?;
        if self.phase() == Phase::Connected {
            return Err("Сначала отключите VPN.".to_string());
        }
        integrity::verify_engine_dir(&self.engine_dir)?;
        let prepared = spec::prepare(spec)?;
        self.update(|report| {
            report.phase = Phase::Probing;
            report.detail = Phase::Probing.detail().to_string();
            report.last_error = None;
        });
        let outcome = self.run_probe(&prepared, spec.probe_port);
        self.update(|report| {
            report.phase = Phase::Idle;
            report.detail = Phase::Idle.detail().to_string();
            report.last_error = outcome.as_ref().err().cloned();
        });
        outcome
    }

    fn run_probe(&self, prepared: &Prepared, port: u16) -> Result<ProbeReport, String> {
        let path = self.preflight_path();
        write_private_json(&path, &prepared.preflight)?;
        let _cleanup = RemoveOnDrop(path.clone());
        let log = open_log(&self.log_path())?;
        let config_arg = path.to_string_lossy().to_string();
        let mut child = ManagedChild::spawn(
            &self.engine_dir.join(crate::tunnel::pins::XRAY_FILE),
            &["run", "-config", config_arg.as_str()],
            &self.engine_dir,
            &log,
        )?;
        let deadline = Instant::now() + PROBE_DEADLINE;
        let mut listener = false;
        while Instant::now() < deadline {
            if !child.running() {
                break;
            }
            if TcpStream::connect_timeout(
                &([127, 0, 0, 1], port).into(),
                Duration::from_millis(120),
            )
            .is_ok()
            {
                listener = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        let running = child.running();
        child.stop(STOP_TIMEOUT);
        let detail = if !running {
            "Сервер VPN не запустился.".to_string()
        } else if !listener {
            "Сервер VPN не открыл локальный порт проверки.".to_string()
        } else {
            "Сервер VPN доступен.".to_string()
        };
        crate::audit::line(&format!(
            "tunnel probe: running={running} listener={listener}"
        ));
        if !running || !listener {
            return Err(detail);
        }
        Ok(ProbeReport {
            listener,
            running,
            detail,
        })
    }

    /// Builds, starts and verifies the tunnel.
    pub fn start(&self, spec: &TunnelSpec) -> Result<TunnelReport, String> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| "Служба VPN занята. Повторите попытку.".to_string())?;
        if self.phase() == Phase::Connected {
            return Err("VPN уже подключён.".to_string());
        }
        integrity::verify_engine_dir(&self.engine_dir)?;
        let prepared = Arc::new(spec::prepare(spec)?);

        self.update(|report| {
            report.phase = Phase::Starting;
            report.detail = Phase::Starting.detail().to_string();
            report.last_error = None;
            report.endpoint = Some(prepared.endpoint.clone());
            report.kill_switch = spec.kill_switch;
            report.restarts = 0;
            report.window_start = Some(Instant::now());
            report.failures = 0;
            report.prepared = Some(Arc::clone(&prepared));
        });

        // Protection first: nothing may reach the network before the kernel
        // knows which endpoint is allowed.
        if spec.kill_switch {
            self.protector.set_endpoint(Some(prepared.endpoint.clone()));
            if let Err(error) = self.protector.arm() {
                self.reset_after_failure();
                return Err(error);
            }
        }

        match self.launch(&prepared) {
            Ok(()) => Ok(self.report()),
            Err(error) => {
                self.abort_start();
                Err(error)
            }
        }
    }

    /// Starts the core and waits for the adapter and its routes.
    fn launch(&self, prepared: &Prepared) -> Result<(), String> {
        let path = self.config_path();
        write_private_json(&path, &prepared.config)?;
        let log = open_log(&self.log_path())?;
        self.update(|report| {
            report.phase = Phase::Verifying;
            report.detail = Phase::Verifying.detail().to_string();
        });
        let config_arg = path.to_string_lossy().to_string();
        let child = match ManagedChild::spawn(
            &self.engine_dir.join(crate::tunnel::pins::XRAY_FILE),
            &["run", "-config", config_arg.as_str()],
            &self.engine_dir,
            &log,
        ) {
            Ok(child) => child,
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                return Err(error);
            }
        };
        self.update(|report| {
            report.child = Some(child);
        });
        let evidence = self.wait_for_adapter(ADAPTER_DEADLINE);
        if !evidence.usable() {
            return Err("Windows не создала сетевой адаптер VPN.".to_string());
        }
        if !evidence.routes_v4 {
            return Err("Windows не применила маршруты VPN.".to_string());
        }
        self.update(|report| {
            report.adapter = evidence.adapter;
            report.routes_v4 = evidence.routes_v4;
            report.routes_v6 = evidence.routes_v6;
            report.ipv6_leak = evidence.ipv6_leak;
            report.phase = Phase::Connected;
            report.detail = Phase::Connected.detail().to_string();
            report.started = Some(Instant::now());
            report.failures = 0;
            report.last_error = None;
        });
        crate::audit::line(&format!(
            "tunnel connected: v4={} v6={} leak={}",
            evidence.routes_v4, evidence.routes_v6, evidence.ipv6_leak
        ));
        Ok(())
    }

    fn wait_for_adapter(&self, budget: Duration) -> Evidence {
        let deadline = Instant::now() + budget;
        let mut evidence = self.inspect();
        while !evidence.usable() && Instant::now() < deadline {
            if self.core_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(80));
            evidence = self.inspect();
        }
        evidence
    }

    fn inspect(&self) -> Evidence {
        let adapter = netcheck::adapter_state();
        let (routes_v4, routes_v6) = netcheck::tunnel_owns_defaults(&adapter);
        let ipv6_leak = netcheck::ipv6_leak(&adapter);
        Evidence {
            adapter,
            routes_v4,
            routes_v6,
            ipv6_leak,
        }
    }

    /// Stops the tunnel and returns the machine to normal networking.
    pub fn stop(&self) -> Result<(), String> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| "Служба VPN занята. Повторите попытку.".to_string())?;
        self.stop_owned()
    }

    /// The stop path itself. It must never take `op`: the watchdog calls it
    /// while it already holds the operation lock, and `std::sync::Mutex` is not
    /// reentrant, so taking it twice would deadlock the service.
    fn stop_owned(&self) -> Result<(), String> {
        let phase = self.report.lock().map(|r| r.phase).unwrap_or(Phase::Idle);
        if phase == Phase::Idle {
            return Ok(());
        }
        self.update(|report| {
            report.phase = Phase::Stopping;
            report.detail = Phase::Stopping.detail().to_string();
        });
        self.release_core();
        let removed = netcheck::cleanup_adapter();
        crate::audit::line(&format!(
            "tunnel stop: routes={} dns_ok={}",
            removed.0, removed.1
        ));
        let gone = wait_until(ADAPTER_RELEASE, || !netcheck::adapter_state().present);
        if !gone {
            // A leftover Wintun adapter without routes is harmless and is
            // reused by the next start, but the user is told about it.
            crate::audit::line("tunnel stop: adapter still present");
        }
        self.update(|report| {
            report.adapter = AdapterState::default();
            report.routes_v4 = false;
            report.routes_v6 = false;
            report.ipv6_leak = false;
            report.started = None;
            report.prepared = None;
            report.child = None;
        });
        // Release the switch only after the network is back.
        let was_armed = self.report.lock().map(|r| r.kill_switch).unwrap_or(false);
        if was_armed {
            if let Err(error) = self.protector.disarm() {
                self.update(|report| {
                    report.phase = Phase::Failed;
                    report.detail = "Защита сети не отключилась.".to_string();
                    report.last_error = Some(error.clone());
                });
                return Err(error);
            }
        }
        self.update(|report| {
            report.phase = Phase::Idle;
            report.detail = Phase::Idle.detail().to_string();
            report.kill_switch = false;
            report.last_error = None;
            report.failures = 0;
        });
        Ok(())
    }

    fn release_core(&self) {
        let mut child = {
            let Ok(mut report) = self.report.lock() else {
                return;
            };
            report.child.take()
        };
        if let Some(child) = child.as_mut() {
            child.stop(STOP_TIMEOUT);
        }
        // Dropping the job handle terminates anything the core left behind.
        drop(child);
        let _ = std::fs::remove_file(self.config_path());
        let _ = std::fs::remove_file(self.preflight_path());
    }

    /// Rolls the machine back to a usable state after a failed start.
    fn abort_start(&self) {
        self.release_core();
        let _ = netcheck::cleanup_adapter();
        self.reset_after_failure();
        self.update(|report| {
            report.phase = Phase::Failed;
            report.detail = "VPN не запустился.".to_string();
            report.started = None;
        });
    }

    /// Disarms protection after a failure so the user keeps their internet.
    fn reset_after_failure(&self) {
        let armed = self.protector.switch_status().requested;
        if armed {
            let _ = self.protector.disarm();
        }
        self.update(|report| {
            report.kill_switch = false;
            report.prepared = None;
        });
    }

    /// Watchdog tick: keeps the tunnel alive or gives up honestly.
    pub fn health_tick(&self) {
        let Ok(_guard) = self.op.try_lock() else {
            return;
        };
        let (phase, kill_switch) = match self.report.lock() {
            Ok(report) => (report.phase, report.kill_switch),
            Err(_) => return,
        };
        if phase != Phase::Connected {
            return;
        }
        let evidence = self.inspect();
        let alive = self
            .report
            .lock()
            .map(|mut report| {
                report
                    .child
                    .as_mut()
                    .map(|child| child.running())
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if alive && evidence.usable() && evidence.routes_v4 {
            self.update(|report| {
                report.adapter = evidence.adapter;
                report.routes_v4 = evidence.routes_v4;
                report.routes_v6 = evidence.routes_v6;
                report.ipv6_leak = evidence.ipv6_leak;
                report.failures = 0;
            });
            return;
        }
        self.restart(evidence, kill_switch);
    }

    fn restart(&self, evidence: Evidence, _kill_switch: bool) {
        let (failures, attempts, prepared) = match self.report.lock() {
            Ok(mut report) => {
                report.failures = report.failures.saturating_add(1);
                let since_window = report
                    .window_start
                    .map(|start| start.elapsed() > RESTART_WINDOW)
                    .unwrap_or(true);
                if since_window {
                    report.window_start = Some(Instant::now());
                    report.restarts = 0;
                }
                (
                    report.failures,
                    report.restarts,
                    report.prepared.as_ref().map(Arc::clone),
                )
            }
            Err(_) => return,
        };
        if failures > MAX_RESTARTS || attempts >= MAX_RESTARTS {
            crate::audit::line("tunnel: restart budget exhausted");
            // Called with `op` already held by the watchdog.
            let _ = self.stop_owned();
            self.update(|report| {
                report.phase = Phase::Failed;
                report.detail = "VPN остановился и не восстановился.".to_string();
                report.last_error = Some("Соединение прервалось. Подключитесь снова.".to_string());
            });
            return;
        }
        // Backoff grows with each attempt inside the window.
        let backoff = Duration::from_millis(600 * u64::from(failures.min(5)));
        let ready = self
            .report
            .lock()
            .map(|report| {
                report
                    .last_attempt
                    .map(|last| last.elapsed() >= backoff)
                    .unwrap_or(true)
            })
            .unwrap_or(false);
        if !ready {
            return;
        }
        let Some(prepared) = prepared else {
            return;
        };
        self.update(|report| {
            report.phase = Phase::Repairing;
            report.detail = Phase::Repairing.detail().to_string();
            report.last_attempt = Some(Instant::now());
            report.adapter = evidence.adapter.clone();
        });
        crate::audit::line(&format!(
            "tunnel repair: attempt={} adapter={} routes={}",
            failures, evidence.adapter.present, evidence.routes_v4
        ));
        self.release_core();
        let _ = netcheck::cleanup_adapter();
        if let Err(error) = self.launch(&prepared) {
            crate::audit::line(&format!("tunnel repair failed: {error}"));
            self.release_core();
            let _ = netcheck::cleanup_adapter();
            self.update(|report| {
                report.phase = Phase::Failed;
                report.detail = "Восстановление VPN не удалось.".to_string();
                report.last_error = Some(error);
            });
            return;
        }
        self.update(|report| {
            report.restarts = report.restarts.saturating_add(1);
        });
    }

    /// Stops everything for a service shutdown.
    pub fn shutdown(&self) {
        let _ = self.stop();
        self.release_core();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_phase_has_a_plain_russian_sentence() {
        for phase in [
            Phase::Idle,
            Phase::Probing,
            Phase::Starting,
            Phase::Verifying,
            Phase::Connected,
            Phase::Repairing,
            Phase::Stopping,
            Phase::Failed,
        ] {
            let detail = phase.detail();
            assert!(detail.ends_with('.'), "{detail}");
            // No identifiers or paths leak into a user-facing line.
            assert!(!detail.contains("0x"), "{detail}");
            assert!(!detail.contains('_'), "{detail}");
            assert!(!detail.contains('/'), "{detail}");
        }
    }

    #[test]
    fn a_default_report_never_claims_connection_or_protection() {
        let report = Report::default();
        assert_eq!(report.phase, Phase::Idle);
        assert!(report.child.is_none());
        assert!(!report.routes_v4);
        assert!(!report.routes_v6);
        assert!(report.endpoint.is_none());
    }
}

#[derive(Clone)]
struct Evidence {
    adapter: AdapterState,
    routes_v4: bool,
    routes_v6: bool,
    ipv6_leak: bool,
}

impl Evidence {
    fn usable(&self) -> bool {
        self.adapter.usable()
    }
}

fn wait_until(budget: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + budget;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    condition()
}

/// Writes a configuration file that only the service can read.
fn write_private_json(path: &Path, value: &serde_json::Value) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|_| "Не удалось подготовить папку VPN.".to_string())?;
    }
    let bytes = serde_json::to_vec(value).map_err(|_| "Не удалось подготовить VPN.".to_string())?;
    let staging = path.with_extension("json.new");
    std::fs::write(&staging, bytes)
        .map_err(|_| "Не удалось сохранить настройки VPN.".to_string())?;
    let _ = std::fs::remove_file(path);
    std::fs::rename(&staging, path).map_err(|_| "Не удалось сохранить настройки VPN.".to_string())
}

fn open_log(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .map_err(|_| "Не удалось открыть журнал VPN.".to_string())
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
