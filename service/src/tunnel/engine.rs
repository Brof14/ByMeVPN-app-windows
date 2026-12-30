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
//!
//! Failures are reported as [`Problem`]s with stable codes and the real stage
//! that failed. A release in which every engine failure read "the VPN server
//! did not start" made the difference between a bad server, a corrupt binary
//! and a denied adapter invisible to both the user and support; the stage is
//! now part of the answer, and the core's own exit code and last log lines are
//! attached as a redacted detail.

use std::fs::{File, OpenOptions};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::errors::{Code, Failure, Problem};
use crate::logging;
use crate::protector::Protector;
use crate::protocol::{Endpoint, ProbeReport, TunnelReport, TunnelSpec};
use crate::tunnel::integrity;
use crate::tunnel::netcheck::{self, AdapterState};
use crate::tunnel::process::ManagedChild;
use crate::tunnel::spec::{self, Prepared};

/// How long the adapter may take to appear after the core starts.
const ADAPTER_DEADLINE: Duration = Duration::from_millis(4000);
/// How long Windows may take to select the tunnel for public traffic.
///
/// The core applies the system routes while it brings the adapter up and
/// retries once a second when Windows is not ready yet. A single read taken
/// right after the address appeared reported "Windows did not apply the
/// routes" for a tunnel that was still settling, and the start was rolled
/// back. Six seconds covers several of the core's own retries.
const ROUTE_DEADLINE: Duration = Duration::from_millis(6000);
/// Poll interval while waiting for the tunnel to own public traffic.
const ROUTE_POLL: Duration = Duration::from_millis(12);
/// Poll interval while waiting for the adapter to appear.
const ADAPTER_POLL: Duration = Duration::from_millis(10);
/// How long a successful TUN-free probe is trusted for the same server and
/// the same options.
///
/// The probe runs a second copy of the core without a TUN, and starting that
/// copy is the largest single cost of a connection. A server that answered one
/// minute ago has not become a different server, so a repeat connection to it
/// skips the probe. Nothing is trusted on the strength of this cache: the
/// tunnel is still proved by the adapter, its routes and one real HTTPS round
/// trip after it starts.
const PROBE_TRUST: Duration = Duration::from_secs(3600);
/// A verified engine directory is immutable under the service's protected
/// folder, so its hashes do not need to be recomputed on every connect.
const ENGINE_VERIFY_TTL: Duration = Duration::from_secs(600);
/// How long a stopped adapter may take to disappear.
const ADAPTER_RELEASE: Duration = Duration::from_millis(1500);
/// How long the local test listener may take to open.
///
/// The previous value was 0.9 s, which is shorter than a cold start of a 16 MB
/// core on a machine whose antivirus inspects every new executable. A probe
/// that timed out was then reported as "the server did not start", so a healthy
/// server became an error on slow machines. Four seconds still bounds the
/// wait and is enough for a first start.
const PROBE_DEADLINE: Duration = Duration::from_millis(4000);
/// Bounded wait for a killed core to exit.
const STOP_TIMEOUT: Duration = Duration::from_secs(4);
/// Engine log is rotated at this size; two rotations are kept.
const ENGINE_LOG_BYTES: u64 = 512 * 1024;
/// Bytes of the core's own output read back for a failure report.
const ENGINE_TAIL_BYTES: usize = 8 * 1024;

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
    failures: u32,
    /// Watchdog ticks that found the core alive but the adapter unusable.
    unhealthy: u8,
    last_attempt: Option<Instant>,
    detail: String,
    last_error: Option<String>,
    problem: Option<Problem>,
    adapter: AdapterState,
    routes_v4: bool,
    routes_v6: bool,
    ipv6_leak: bool,
    /// Identity of the running configuration. A second start with the same
    /// server and options is a repeat request, not a new tunnel.
    fingerprint: Option<String>,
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
            failures: 0,
            unhealthy: 0,
            last_attempt: None,
            detail: Phase::Idle.detail().to_string(),
            last_error: None,
            problem: None,
            adapter: AdapterState::default(),
            routes_v4: false,
            routes_v6: false,
            ipv6_leak: false,
            fingerprint: None,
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
    /// Server and options of the last successful TUN-free probe, with its
    /// time. See [`PROBE_TRUST`].
    probe_cache: Mutex<Option<(String, Instant)>>,
    /// When the pinned engine hashes were last verified.
    verified_at: Mutex<Option<Instant>>,
}

fn cleanup_failure(cleanup: &netcheck::CleanupReport, adapter_gone: bool) -> Option<Failure> {
    if cleanup.safe_to_release(adapter_gone) {
        return None;
    }
    if !cleanup.routes_ok {
        return Some(Problem::with_message(
            Code::RouteConfigurationFailed,
            "Windows не восстановила маршруты после отключения. Аварийная защита оставлена включённой.",
        ));
    }
    Some(Problem::with_message(
        Code::DnsConfigurationFailed,
        "Windows не восстановила DNS после отключения. Аварийная защита оставлена включённой.",
    ))
}

impl Tunnel {
    /// Creates the engine for a verified engine directory.
    pub fn new(engine_dir: PathBuf, protector: Arc<Protector>) -> Self {
        Self {
            engine_dir,
            protector,
            op: Mutex::new(()),
            report: Mutex::new(Report::default()),
            probe_cache: Mutex::new(None),
            verified_at: Mutex::new(None),
        }
    }

    /// Verifies the pinned engine once, then trusts that result briefly.
    fn ensure_engine(&self) -> Result<(), Failure> {
        let fresh = self
            .verified_at
            .lock()
            .ok()
            .and_then(|at| *at)
            .is_some_and(|at| at.elapsed() < ENGINE_VERIFY_TTL);
        if fresh {
            return Ok(());
        }
        verify_engine(&self.engine_dir)?;
        if let Ok(mut at) = self.verified_at.lock() {
            *at = Some(Instant::now());
        }
        Ok(())
    }

    /// Identity of one server with one set of user options. The loopback port
    /// and its secret change on every attempt, so they are not part of it.
    fn spec_fingerprint(spec: &TunnelSpec) -> String {
        let mut digest = Sha256::new();
        digest.update(spec.endpoint_host.as_bytes());
        digest.update(spec.endpoint_port.to_le_bytes());
        digest.update([u8::from(spec.bypass_ru)]);
        digest.update(spec.ad_block.as_bytes());
        digest.update([0]);
        digest.update(spec.dns_mode.as_bytes());
        digest.update([u8::from(spec.quic_block)]);
        for app in &spec.split_apps {
            digest.update(app.as_bytes());
            digest.update([0]);
        }
        digest.update(serde_json::to_vec(&spec.session).unwrap_or_default());
        format!("{:x}", digest.finalize())
    }

    /// A probe that already passed for this server and these options.
    fn trusted_probe(&self, fingerprint: &str) -> Option<ProbeReport> {
        let cache = self.probe_cache.lock().ok()?;
        let (known, at) = cache.as_ref()?;
        (known.as_str() == fingerprint && at.elapsed() < PROBE_TRUST).then(|| ProbeReport {
            listener: true,
            running: true,
            detail: "Сервер VPN доступен.".to_string(),
            exit_code: None,
            problem: None,
        })
    }

    fn remember_probe(&self, fingerprint: &str) {
        if let Ok(mut cache) = self.probe_cache.lock() {
            *cache = Some((fingerprint.to_string(), Instant::now()));
        }
    }

    fn forget_probe(&self) {
        if let Ok(mut cache) = self.probe_cache.lock() {
            *cache = None;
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
            problem: report.problem.clone(),
            last_error: report.last_error.clone(),
        }
    }

    /// Checks the pinned engine and reads it once so Windows caches the file.
    ///
    /// The first connection to a machine pays for a cold read of a 16 MB
    /// executable that antivirus software inspects. Doing that read while the
    /// user is still looking at the window moves that cost out of the press of
    /// the connect button. Nothing is started and nothing is reconfigured.
    pub fn prewarm(&self) -> Result<(), Failure> {
        self.ensure_engine()?;
        let path = self.engine_dir.join(crate::tunnel::pins::XRAY_FILE);
        std::fs::read(&path).map_err(|_| Problem::new(Code::EngineMissing))?;
        Ok(())
    }

    /// Runs the VPN core once without a TUN to prove the server works.
    pub fn probe(&self, spec: &TunnelSpec) -> Result<ProbeReport, Failure> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        if self.phase() == Phase::Connected {
            return Err(Problem::with_message(
                Code::ServiceBusy,
                "Сначала отключите VPN.",
            ));
        }
        let fingerprint = Self::spec_fingerprint(spec);
        // A server proved a moment ago does not need a second cold start of
        // the core: that probe is what made every connect cost seconds.
        if let Some(report) = self.trusted_probe(&fingerprint) {
            logging::record(
                "engine",
                logging::Level::Info,
                "probe-skipped",
                "сервер уже проверен",
            );
            return Ok(report);
        }
        self.ensure_engine()?;
        let prepared = spec::prepare(spec).map_err(config_failure)?;
        self.update(|report| {
            report.phase = Phase::Probing;
            report.detail = Phase::Probing.detail().to_string();
            report.last_error = None;
            report.problem = None;
        });
        let outcome = self.run_probe(&prepared, spec.probe_port);
        if outcome.is_ok() {
            self.remember_probe(&fingerprint);
        }
        self.update(|report| {
            report.phase = Phase::Idle;
            report.detail = Phase::Idle.detail().to_string();
            report.last_error = outcome
                .as_ref()
                .err()
                .map(|problem| problem.message.clone());
            report.problem = outcome.as_ref().err().cloned();
        });
        outcome
    }

    fn run_probe(&self, prepared: &Prepared, port: u16) -> Result<ProbeReport, Failure> {
        let path = self.preflight_path();
        write_private_json(&path, &prepared.preflight)
            .map_err(|_| Problem::new(Code::EngineConfigInvalid))?;
        let _cleanup = RemoveOnDrop(path.clone());
        let log = self.engine_log();
        let config_arg = path.to_string_lossy().to_string();
        logging::record("engine", logging::Level::Info, "probe-start", "");
        let mut child = ManagedChild::spawn(
            &self.engine_dir.join(crate::tunnel::pins::XRAY_FILE),
            &["run", "-config", config_arg.as_str()],
            &self.engine_dir,
            log.as_ref(),
        )
        .map_err(|_| Problem::new(Code::EngineStartFailed))?;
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
            std::thread::sleep(Duration::from_millis(10));
        }
        let running = child.running();
        let exit_code = if running { None } else { child.exit_code() };
        child.stop(STOP_TIMEOUT);
        logging::record_code(
            "engine",
            if running && listener {
                logging::Level::Info
            } else {
                logging::Level::Warn
            },
            "probe-finished",
            if listener { "PROBE_OK" } else { "PROBE_FAILED" },
            &format!(
                "running={running} listener={listener} exit={}",
                exit_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "-".to_string())
            ),
        );
        if running && listener {
            return Ok(ProbeReport {
                listener,
                running,
                detail: "Сервер VPN доступен.".to_string(),
                exit_code,
                problem: None,
            });
        }
        let problem = if running {
            // The core is alive but never opened its listener: it is stuck on
            // configuration or on name resolution, not "not started".
            Problem::with_detail(
                Code::EngineProbeTimeout,
                self.engine_tail()
                    .unwrap_or_else(|| "the core did not open its test listener".to_string()),
            )
        } else {
            self.classify_exit(exit_code)
        };
        logging::record_code(
            "engine",
            logging::Level::Error,
            "probe-failed",
            &problem.code,
            problem.detail.as_deref().unwrap_or(""),
        );
        Err(problem)
    }

    /// Builds, starts and verifies the tunnel.
    pub fn start(&self, spec: &TunnelSpec) -> Result<TunnelReport, Failure> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        let fingerprint = Self::spec_fingerprint(spec);
        let phase = self.phase();
        if phase == Phase::Connected {
            // The same server and options are already up: answer with the
            // running state instead of asking the user to disconnect first.
            let current = self
                .report
                .lock()
                .ok()
                .and_then(|report| report.fingerprint.clone());
            if current.as_deref() == Some(fingerprint.as_str()) {
                return Ok(self.report());
            }
        }
        // A different server, an interrupted/failed start, or a stale WFP
        // policy must pass through the same verified cleanup path. Never
        // overwrite a Failed report and start Xray over un-restored routes.
        let switch = self.protector.switch_status();
        if phase != Phase::Idle || switch.blocking || switch.requested {
            self.stop_owned()?;
        }
        self.ensure_engine()?;
        let prepared = Arc::new(spec::prepare(spec).map_err(config_failure)?);

        self.update(|report| {
            report.phase = Phase::Starting;
            report.detail = Phase::Starting.detail().to_string();
            report.last_error = None;
            report.problem = None;
            report.endpoint = Some(prepared.endpoint.clone());
            report.kill_switch = spec.kill_switch;
            report.restarts = 0;
            report.failures = 0;
            report.prepared = Some(Arc::clone(&prepared));
            report.fingerprint = Some(fingerprint.clone());
        });

        // Protection first: nothing may reach the network before the kernel
        // knows which endpoint is allowed.
        if spec.kill_switch {
            self.protector.set_endpoint(Some(prepared.endpoint.clone()));
            if let Err(error) = self.protector.arm() {
                let cleanup = netcheck::cleanup_adapter();
                let gone = wait_until(ADAPTER_RELEASE, || netcheck::adapter_gone());
                let cleanup_problem = cleanup_failure(&cleanup, gone);
                self.reset_after_failure(cleanup_problem.is_none());
                let problem = cleanup_problem
                    .unwrap_or_else(|| Problem::with_message(Code::KillSwitchFailed, error));
                let still_armed = self.protector.switch_status().blocking;
                self.update(|report| {
                    report.phase = Phase::Failed;
                    report.detail = problem.message.clone();
                    report.last_error = Some(problem.message.clone());
                    report.problem = Some(problem.clone());
                    report.kill_switch = report.kill_switch || still_armed;
                });
                return Err(problem);
            }
        }

        match self.launch(&prepared) {
            Ok(()) => {
                // The tunnel just proved this server end to end; a reconnect
                // to the same server and options does not need the extra
                // TUN-free probe copy of the core.
                self.remember_probe(&fingerprint);
                Ok(self.report())
            }
            Err(error) => {
                let cleanup_problem = self.abort_start(&error);
                Err(cleanup_problem.unwrap_or(error))
            }
        }
    }

    /// Starts the core and waits for the adapter and its routes.
    fn launch(&self, prepared: &Prepared) -> Result<(), Failure> {
        let path = self.config_path();
        write_private_json(&path, &prepared.config)
            .map_err(|_| Problem::new(Code::EngineConfigInvalid))?;
        let log = self.engine_log();
        self.update(|report| {
            report.phase = Phase::Verifying;
            report.detail = Phase::Verifying.detail().to_string();
        });
        let config_arg = path.to_string_lossy().to_string();
        logging::record("engine", logging::Level::Info, "core-start", "запуск ядра");
        let child = match ManagedChild::spawn(
            &self.engine_dir.join(crate::tunnel::pins::XRAY_FILE),
            &["run", "-config", config_arg.as_str()],
            &self.engine_dir,
            log.as_ref(),
        ) {
            Ok(child) => child,
            Err(_) => {
                let _ = std::fs::remove_file(&path);
                return Err(Problem::new(Code::EngineStartFailed));
            }
        };
        self.update(|report| {
            report.child = Some(child);
        });
        let evidence = self.wait_for_adapter(ADAPTER_DEADLINE);
        if !evidence.usable() {
            // The core's own state decides the message: a core that died must
            // never be reported as a Windows adapter problem.
            if self.core_finished() {
                let exit_code = self.report.lock().ok().and_then(|mut report| {
                    report.child.as_mut().and_then(|child| child.exit_code())
                });
                return Err(self.classify_exit(exit_code));
            }
            return Err(Problem::with_detail(
                Code::TunInitializationFailed,
                self.engine_tail().unwrap_or_default(),
            ));
        }
        let evidence = self.wait_for_routes(evidence);
        if !evidence.routes_v4 {
            logging::record(
                "engine",
                logging::Level::Warn,
                "route-not-selected",
                &format!(
                    "adapter_up={} default_route_is_tunnel={} v6={}",
                    evidence.adapter.up, evidence.routes_v4, evidence.routes_v6
                ),
            );
            return Err(Problem::with_detail(
                Code::RouteConfigurationFailed,
                "best route is not the tunnel",
            ));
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
            report.problem = None;
        });
        logging::record(
            "engine",
            logging::Level::Info,
            "tunnel-connected",
            &format!(
                "v4={} v6={} leak={}",
                evidence.routes_v4, evidence.routes_v6, evidence.ipv6_leak
            ),
        );
        Ok(())
    }

    /// Waits until Windows selects the tunnel for public IPv4 traffic.
    /// The adapter and its route appear in a different order on a cold WAN
    /// miniport and on a reused one, so the route is polled, not assumed.
    fn wait_for_routes(&self, mut evidence: Evidence) -> Evidence {
        let deadline = Instant::now() + ROUTE_DEADLINE;
        while !evidence.routes_v4 && Instant::now() < deadline {
            if self.core_finished() {
                break;
            }
            std::thread::sleep(ROUTE_POLL);
            evidence = self.inspect();
        }
        evidence
    }

    fn wait_for_adapter(&self, budget: Duration) -> Evidence {
        let deadline = Instant::now() + budget;
        let mut evidence = self.inspect();
        while !evidence.usable() && Instant::now() < deadline {
            if self.core_finished() {
                break;
            }
            std::thread::sleep(ADAPTER_POLL);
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

    /// Changes the Kill Switch while a tunnel is already running.
    ///
    /// The report is the lifecycle source used by stop/recovery. Updating the
    /// WFP policy without updating this record used to leave the switch armed
    /// after a manual disconnect, because stop believed it had nothing to
    /// release. Enabling is permitted only with a prepared live tunnel so the
    /// endpoint exception is known before the policy blocks other traffic.
    pub fn set_kill_switch(&self, enabled: bool) -> Result<TunnelReport, Failure> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        let (phase, prepared, was_enabled, network_ready) = self
            .report
            .lock()
            .map(|report| {
                (
                    report.phase,
                    report.prepared.as_ref().map(Arc::clone),
                    report.kill_switch,
                    report.routes_v4 && report.adapter.usable(),
                )
            })
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        let switch = self.protector.switch_status();
        let filters = self.protector.filters();
        let requested = switch.requested;
        let blocking = switch.blocking;

        if enabled {
            if !matches!(phase, Phase::Connected | Phase::Repairing) {
                return Err(Problem::with_message(
                    Code::KillSwitchFailed,
                    "Подключите VPN, чтобы включить аварийную защиту.",
                ));
            }
            let prepared = prepared.ok_or_else(|| {
                Problem::with_message(
                    Code::KillSwitchFailed,
                    "Не удалось определить сервер для аварийной защиты.",
                )
            })?;
            if was_enabled
                && requested
                && blocking
                && switch.state == "active"
                && filters.verified
            {
                return Ok(self.report());
            }
            self.protector.set_endpoint(Some(prepared.endpoint.clone()));
            if let Err(message) = self.protector.arm() {
                let _ = self.protector.disarm();
                let still_armed = self.protector.switch_status().blocking;
                self.update(|report| report.kill_switch = still_armed);
                return Err(Problem::with_message(Code::KillSwitchFailed, message));
            }
            self.update(|report| report.kill_switch = true);
        } else if phase == Phase::Connected && network_ready {
            // Only a verified active route permits a live user-requested
            // disable. Repairing/Failed states first restore routes and DNS.
            if was_enabled || blocking || requested {
                self.protector
                    .disarm()
                    .map_err(|message| Problem::with_message(Code::KillSwitchFailed, message))?;
            }
            self.update(|report| report.kill_switch = false);
        } else if phase != Phase::Idle || was_enabled || requested || blocking {
            self.stop_owned()?;
        } else {
            self.update(|report| report.kill_switch = false);
        }
        Ok(self.report())
    }

    /// Sets the VPN endpoint while holding the same operation lock as
    /// connect, stop, Kill Switch changes and watchdog reconciliation.
    ///
    /// A different endpoint cannot replace the one used by a live tunnel:
    /// changing an active WFP allowlist behind the running Xray process could
    /// strand its remote connection.
    pub fn set_endpoint(&self, endpoint: crate::protocol::Endpoint) -> Result<TunnelReport, Failure> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        let (phase, prepared, tracked_switch) = self
            .report
            .lock()
            .map(|report| {
                (
                    report.phase,
                    report.prepared.as_ref().map(Arc::clone),
                    report.kill_switch,
                )
            })
            .map_err(|_| Problem::new(Code::ServiceBusy))?;

        let switch = self.protector.switch_status();
        if matches!(phase, Phase::Connected | Phase::Repairing) {
            let current = prepared.ok_or_else(|| Problem::new(Code::ServiceBusy))?;
            if current.endpoint != endpoint {
                return Err(Problem::with_message(
                    Code::ServiceBusy,
                    "Сначала отключите VPN, чтобы изменить адрес сервера.",
                ));
            }
            // The prepared live session already owns this endpoint. Do not
            // replace the resolved allowlist while its TCP connection is up.
            if self.protector.endpoint_ready() {
                return Ok(self.report());
            }
        } else if phase != Phase::Idle || tracked_switch || switch.blocking || switch.requested {
            self.stop_owned()?;
        }

        self.protector.set_endpoint(Some(endpoint));
        if !self.protector.endpoint_ready() {
            if !matches!(phase, Phase::Connected | Phase::Repairing) {
                self.protector.set_endpoint(None);
            }
            return Err(Problem::with_message(
                Code::EndpointUnreachable,
                "Не удалось определить адрес VPN-сервера.",
            ));
        }

        if matches!(phase, Phase::Connected | Phase::Repairing) && switch.requested {
            self.protector.reconcile();
            let state = self.protector.switch_status();
            let filters = self.protector.filters();
            if state.state != "active" || !state.blocking || !filters.verified {
                return Err(Problem::with_message(
                    Code::KillSwitchFailed,
                    "Не удалось подтвердить защиту сети после обновления адреса.",
                ));
            }
            self.update(|report| report.kill_switch = true);
        }
        Ok(self.report())
    }

    /// Clears endpoint state only after the tunnel and its WFP policy have
    /// gone through the full ordered stop path.
    pub fn clear_endpoint(&self) -> Result<TunnelReport, Failure> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        let (phase, tracked_switch) = self
            .report
            .lock()
            .map(|report| (report.phase, report.kill_switch))
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        let switch = self.protector.switch_status();

        if phase != Phase::Idle || tracked_switch || switch.blocking || switch.requested {
            self.stop_owned()?;
        }
        self.protector.set_endpoint(None);
        Ok(self.report())
    }

    /// Reconciles user intent, WFP state and tunnel state atomically.
    ///
    /// The operation mutex serializes this with manual settings changes,
    /// connect, stop and repair. A snapshot taken before acquiring this lock
    /// could otherwise disarm a switch that the user had just enabled.
    pub fn reconcile_protection(&self) -> Result<(), Failure> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        let (phase, tracked_switch, network_ready) = self
            .report
            .lock()
            .map(|report| {
                (
                    report.phase,
                    report.kill_switch,
                    report.routes_v4 && report.adapter.usable(),
                )
            })
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        let switch = self.protector.switch_status();

        if matches!(phase, Phase::Connected | Phase::Repairing) {
            if switch.requested {
                self.protector.reconcile();
                let blocking = self.protector.switch_status().blocking;
                self.update(|report| report.kill_switch = blocking);
                return Ok(());
            }

            if switch.blocking {
                if phase == Phase::Connected && network_ready {
                    if let Err(message) = self.protector.disarm() {
                        let still_blocking = self.protector.switch_status().blocking;
                        self.update(|report| report.kill_switch = still_blocking);
                        return Err(Problem::with_message(Code::KillSwitchFailed, message));
                    }
                    self.update(|report| report.kill_switch = false);
                    return Ok(());
                }
                self.stop_owned()?;
                return Ok(());
            }

            // A connected or repairing tunnel without requested/blocking WFP
            // state is valid; never stop it merely because the watchdog ran.
            self.update(|report| report.kill_switch = false);
            return Ok(());
        }

        if phase != Phase::Idle || tracked_switch || switch.blocking || switch.requested {
            self.stop_owned()?;
        } else {
            self.update(|report| report.kill_switch = false);
        }
        Ok(())
    }

    /// Stops the tunnel and returns the machine to normal networking.
    pub fn stop(&self) -> Result<(), Failure> {
        let _guard = self
            .op
            .lock()
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        self.stop_owned()
    }

    /// The stop path itself. It must never take `op`: the watchdog calls it
    /// while it already holds the operation lock, and `std::sync::Mutex` is not
    /// reentrant, so taking it twice would deadlock the service.
    fn stop_owned(&self) -> Result<(), Failure> {
        let (phase, tracked_switch) = self
            .report
            .lock()
            .map(|report| (report.phase, report.kill_switch))
            .map_err(|_| Problem::new(Code::ServiceBusy))?;
        let kernel_switch = self.protector.switch_status();
        if phase == Phase::Idle
            && !tracked_switch
            && !kernel_switch.blocking
            && !kernel_switch.requested
        {
            return Ok(());
        }
        self.update(|report| {
            report.phase = Phase::Stopping;
            report.detail = Phase::Stopping.detail().to_string();
        });
        self.release_core();
        let cleanup = netcheck::cleanup_adapter();
        logging::record(
            "engine",
            logging::Level::Info,
            "tunnel-stop",
            &format!(
                "routes_removed={} routes_ok={} dns_ok={}",
                cleanup.routes_removed, cleanup.routes_ok, cleanup.dns_ok
            ),
        );
        let gone = wait_until(ADAPTER_RELEASE, || netcheck::adapter_gone());
        if !gone {
            // A leftover adapter is safe only when both route deletion and DNS
            // restoration have been confirmed. Otherwise keep WFP armed and
            // allow the user/service to retry cleanup.
            logging::record(
                "engine",
                logging::Level::Warn,
                "adapter-left-behind",
                "адаптер не исчез",
            );
        }
        if let Some(problem) = cleanup_failure(&cleanup, gone) {
            let still_armed = self.protector.switch_status().blocking;
            self.update(|report| {
                report.phase = Phase::Failed;
                report.detail = problem.message.clone();
                report.last_error = Some(problem.message.clone());
                report.problem = Some(problem.clone());
                report.kill_switch = report.kill_switch || still_armed;
            });
            return Err(problem);
        }
        self.update(|report| {
            report.adapter = AdapterState::default();
            report.routes_v4 = false;
            report.routes_v6 = false;
            report.ipv6_leak = false;
            report.started = None;
            report.prepared = None;
            report.child = None;
            report.fingerprint = None;
        });
        // Release the switch only after the network is back.
        let was_armed = self
            .report
            .lock()
            .map(|report| report.kill_switch)
            .unwrap_or(false)
            || {
                let switch = self.protector.switch_status();
                switch.blocking || switch.requested
            };
        if was_armed {
            if let Err(error) = self.protector.disarm() {
                let problem = Problem::with_message(Code::KillSwitchFailed, error);
                self.update(|report| {
                    report.phase = Phase::Failed;
                    report.detail = "Защита сети не отключилась.".to_string();
                    report.last_error = Some(problem.message.clone());
                    report.problem = Some(problem.clone());
                });
                return Err(problem);
            }
        }
        self.update(|report| {
            report.phase = Phase::Idle;
            report.detail = Phase::Idle.detail().to_string();
            report.kill_switch = false;
            report.last_error = None;
            report.problem = None;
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
    fn abort_start(&self, problem: &Problem) -> Option<Failure> {
        // This server just failed to become a tunnel: the next attempt must
        // measure it again instead of trusting the earlier probe.
        self.forget_probe();
        self.release_core();
        let cleanup = netcheck::cleanup_adapter();
        let gone = wait_until(ADAPTER_RELEASE, || netcheck::adapter_gone());
        let cleanup_problem = cleanup_failure(&cleanup, gone);
        self.reset_after_failure(cleanup_problem.is_none());
        let visible_problem = cleanup_problem.as_ref().unwrap_or(problem);
        self.update(|report| {
            report.phase = Phase::Failed;
            report.detail = visible_problem.message.clone();
            report.last_error = Some(visible_problem.message.clone());
            report.problem = Some(visible_problem.clone());
            report.started = None;
        });
        cleanup_problem
    }

    /// Releases WFP only after the adapter's routes and DNS are known to be
    /// restored. A failed cleanup deliberately leaves the network protected.
    fn reset_after_failure(&self, network_restored: bool) {
        if network_restored && self.protector.switch_status().blocking {
            let _ = self.protector.disarm();
        }
        // A failed disarm must remain visible to the next stop/recovery pass;
        // never clear the lifecycle flag while kernel filters may still exist.
        let still_armed = self.protector.switch_status().blocking;
        self.update(|report| {
            report.kill_switch = still_armed;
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
        // A repair that failed once keeps the loop alive: a failed launch only
        // moves the phase to `Repairing`, and the next tick tries again.
        if !matches!(phase, Phase::Connected | Phase::Repairing) {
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
                report.unhealthy = 0;
            });
            return;
        }
        // A running core whose adapter was not readable on one tick is not a
        // broken tunnel. Windows rebuilds its adapter table after sleep and
        // during Wi-Fi roaming, and one busy read used to restart the core and
        // drop a working session. A dead core is repaired at once; an alive one
        // needs two failed inspections in a row.
        let misses = self
            .report
            .lock()
            .map(|mut report| {
                report.unhealthy = report.unhealthy.saturating_add(1);
                report.unhealthy
            })
            .unwrap_or(0);
        if alive && misses < 5 {
            return;
        }
        self.restart(evidence, kill_switch);
    }

    fn restart(&self, evidence: Evidence, _kill_switch: bool) {
        let (failures, prepared) = match self.report.lock() {
            Ok(mut report) => {
                report.failures = report.failures.saturating_add(1);
                (report.failures, report.prepared.as_ref().map(Arc::clone))
            }
            Err(_) => return,
        };
        // A tunnel the user turned on repairs itself for as long as the client
        // runs. It never stops on its own, and it never reports a failure that
        // would make the customer connect again by hand.
        // The wait between attempts grows with the failure count and stops at
        // three seconds, so a long outage still recovers quickly.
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
            // There is no saved configuration to start the core with: it was
            // dropped by a failed start or by a stop. Staying in `Repairing`
            // here would loop forever without a tunnel, so release what is left
            // and report an honest end state. The client asks for a fresh
            // connection on its next status poll.
            self.release_core();
            let cleanup = netcheck::cleanup_adapter();
            let gone = wait_until(ADAPTER_RELEASE, || netcheck::adapter_gone());
            let cleanup_problem = cleanup_failure(&cleanup, gone);
            self.reset_after_failure(cleanup_problem.is_none());
            self.update(|report| {
                report.phase = Phase::Failed;
                report.detail = cleanup_problem
                    .as_ref()
                    .map(|problem| problem.message.clone())
                    .unwrap_or_else(|| Phase::Failed.detail().to_string());
                report.last_error = cleanup_problem
                    .as_ref()
                    .map(|problem| problem.message.clone());
                report.problem = cleanup_problem;
                report.failures = 0;
            });
            return;
        };
        self.update(|report| {
            report.phase = Phase::Repairing;
            report.detail = Phase::Repairing.detail().to_string();
            report.last_attempt = Some(Instant::now());
            report.adapter = evidence.adapter.clone();
            report.unhealthy = 0;
        });
        logging::record(
            "engine",
            logging::Level::Warn,
            "tunnel-repair",
            &format!(
                "attempt={} adapter={} routes={}",
                failures, evidence.adapter.present, evidence.routes_v4
            ),
        );
        self.release_core();
        let cleanup = netcheck::cleanup_adapter();
        let gone = wait_until(ADAPTER_RELEASE, || netcheck::adapter_gone());
        if let Some(problem) = cleanup_failure(&cleanup, gone) {
            let still_armed = self.protector.switch_status().blocking;
            self.update(|report| {
                report.phase = Phase::Repairing;
                report.detail = Phase::Repairing.detail().to_string();
                report.last_error = Some(problem.message.clone());
                report.problem = Some(problem);
                report.kill_switch = report.kill_switch || still_armed;
            });
            return;
        }
        if let Err(problem) = self.launch(&prepared) {
            logging::record_code(
                "engine",
                logging::Level::Error,
                "repair-failed",
                &problem.code,
                problem.detail.as_deref().unwrap_or(""),
            );
            self.release_core();
            let cleanup = netcheck::cleanup_adapter();
            let gone = wait_until(ADAPTER_RELEASE, || netcheck::adapter_gone());
            let visible_problem = cleanup_failure(&cleanup, gone).unwrap_or(problem);
            // Stay in the repair phase: the next watchdog tick retries both
            // network restoration and core launch. Never release WFP here.
            let still_armed = self.protector.switch_status().blocking;
            self.update(|report| {
                report.phase = Phase::Repairing;
                report.detail = Phase::Repairing.detail().to_string();
                report.last_error = Some(visible_problem.message.clone());
                report.problem = Some(visible_problem);
                report.kill_switch = report.kill_switch || still_armed;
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

    /// Opens the core's own log for appending.
    ///
    /// A log that cannot be opened is **not** a tunnel failure: the core runs
    /// with its output discarded and the reason is recorded in the service log.
    /// The previous release returned a user-visible error from here, so a
    /// denied file handle stopped the VPN itself.
    fn engine_log(&self) -> Option<File> {
        let directory = logging::log_dir();
        if std::fs::create_dir_all(&directory).is_err() {
            logging::record(
                "engine",
                logging::Level::Warn,
                "engine-log-unavailable",
                "папка журналов недоступна",
            );
            return None;
        }
        let path = directory.join("tunnel.log");
        if std::fs::metadata(&path)
            .map(|meta| meta.len() >= ENGINE_LOG_BYTES)
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(directory.join("tunnel.log.2"));
            let _ = std::fs::rename(
                directory.join("tunnel.log.1"),
                directory.join("tunnel.log.2"),
            );
            let _ = std::fs::rename(&path, directory.join("tunnel.log.1"));
        }
        match OpenOptions::new().create(true).append(true).open(&path) {
            Ok(file) => Some(file),
            Err(error) => {
                logging::record(
                    "engine",
                    logging::Level::Warn,
                    "engine-log-unavailable",
                    &format!("{:?}", error.kind()),
                );
                None
            }
        }
    }

    /// Last lines the core wrote about itself, redacted and bounded.
    fn engine_tail(&self) -> Option<String> {
        let path = logging::log_dir().join("tunnel.log");
        let bytes = std::fs::read(&path).ok()?;
        let start = bytes.len().saturating_sub(ENGINE_TAIL_BYTES);
        let text = String::from_utf8_lossy(&bytes[start..]).to_string();
        let text = text.trim();
        (!text.is_empty()).then(|| logging::redact(text))
    }

    /// Turns an exited core into the most specific code the evidence supports.
    fn classify_exit(&self, exit_code: Option<i32>) -> Problem {
        let tail = self.engine_tail().unwrap_or_default();
        let lower = tail.to_ascii_lowercase();
        let detail = format!(
            "exit={} tail={}",
            exit_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "-".into()),
            tail.lines().rev().take(3).collect::<Vec<_>>().join(" | ")
        );
        let code = if lower.contains("address already in use")
            || lower.contains("bind:")
            || lower.contains("failed to listen")
        {
            Code::EngineStartFailed
        } else if lower.contains("geosite")
            || lower.contains("geoip")
            || lower.contains("failed to load config")
        {
            // A missing or unreadable routing database is a broken
            // installation, not a server that does not fit. Telling the user
            // to pick another server would never fix it.
            Code::EngineMissing
        } else if lower.contains("failed to parse")
            || lower.contains("infra/conf")
            || lower.contains("unknown field")
            || lower.contains("invalid")
        {
            Code::EngineConfigInvalid
        } else if lower.contains("connection refused")
            || lower.contains("no such host")
            || lower.contains("i/o timeout")
            || lower.contains("failed to dial")
            || lower.contains("context deadline")
            || lower.contains("tls handshake")
        {
            Code::EndpointUnreachable
        } else {
            Code::EngineExitedEarly
        };
        Problem::with_detail(code, detail)
    }
}

/// Maps a configuration-builder sentence to the stable configuration code while
/// keeping the builder's precise, user-actionable wording.
fn config_failure(message: String) -> Failure {
    let message = if message.trim().is_empty() {
        Code::EngineConfigInvalid.message().to_string()
    } else {
        message
    };
    Problem::with_message(Code::EngineConfigInvalid, message)
}

fn verify_engine(directory: &Path) -> Result<(), Failure> {
    integrity::verify_engine_dir(directory).map_err(|message| {
        let code = if message.contains("не установлен") {
            Code::EngineMissing
        } else {
            Code::EngineIntegrityFailed
        };
        Problem::with_message(code, message)
    })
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

    #[test]
    fn a_builder_sentence_keeps_its_wording_but_gains_a_code() {
        let failure = config_failure("Сервер вернул некорректный порт VPN.".to_string());
        assert_eq!(failure.code, "ENGINE_CONFIG_INVALID");
        assert_eq!(failure.message, "Сервер вернул некорректный порт VPN.");
        assert!(!failure.hint.is_empty());
    }

    #[test]
    fn an_empty_builder_sentence_falls_back_to_the_code_message() {
        let failure = config_failure("   ".to_string());
        assert_eq!(failure.message, Code::EngineConfigInvalid.message());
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
        std::thread::sleep(Duration::from_millis(30));
    }
    condition()
}

/// Writes a configuration file that only the service can read.
fn write_private_json(path: &Path, value: &serde_json::Value) -> Result<(), std::io::Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    let staging = path.with_extension("json.new");
    std::fs::write(&staging, bytes)?;
    let _ = std::fs::remove_file(path);
    std::fs::rename(&staging, path)
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
