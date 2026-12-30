//! The service's command dispatcher and single status source.
//!
//! [`Runtime`] owns the kill switch ([`Protector`]) and the VPN engine
//! ([`Tunnel`]). Every privileged operation in the product is reachable from
//! here and nowhere else: the IPC layer only validates a typed command and
//! hands it over.
//!
//! Failures leave as [`Problem`]s, which carry a stable code, a Russian
//! sentence and a safe next step. The IPC layer used to flatten them into one
//! string, and the client could only show it verbatim; codes are what let the
//! app distinguish "the service is still starting" from "the server refused
//! us" and react, instead of telling the user to reinstall.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::errors::{Code, Failure, Problem};
use crate::logging;
use crate::protector::Protector;
use crate::protocol::{
    Command, FilterView, KillSwitchView, StatusReport, TunnelReport, PROTOCOL_VERSION,
};
use crate::tunnel::engine::Tunnel;
use crate::VERSION;

/// The privileged runtime.
pub struct Runtime {
    protector: Arc<Protector>,
    tunnel: Arc<Tunnel>,
    /// Whether the published engine matches its pins, measured once at start.
    /// Hashing 16 MB on every status poll would be wasteful; the installer
    /// republishes the engine and restarts the service, so a start is the
    /// right moment to measure it.
    engine_ready: bool,
}

impl Runtime {
    /// Opens the filter engine and prepares the tunnel engine.
    pub fn start() -> Result<Self, Failure> {
        let protector =
            Arc::new(Protector::start().map_err(|message| {
                Problem::with_message(Code::ServiceRuntimeUnavailable, message)
            })?);
        let engine_dir = crate::audit::data_dir().join("engine");
        let engine_ready = crate::tunnel::install::engine_ready();
        if !engine_ready {
            logging::record_code(
                "engine",
                logging::Level::Warn,
                "engine-not-ready",
                "ENGINE_BINARY_MISSING",
                "опубликованные компоненты не совпали с закреплёнными",
            );
        }
        let tunnel = Arc::new(Tunnel::new(engine_dir, Arc::clone(&protector)));
        Ok(Self {
            protector,
            tunnel,
            engine_ready,
        })
    }

    /// Executes one validated command.
    pub fn handle(&self, command: Command) -> Result<Option<StatusReport>, Failure> {
        match command {
            Command::Ping => Ok(None),
            Command::Status => Ok(Some(self.status())),
            Command::Diagnostics => Ok(Some(self.diagnostics())),
            Command::Logs { max_bytes } => {
                let mut status = self.status();
                let view = logging::tail(max_bytes as usize);
                logging::record(
                    "service",
                    logging::Level::Info,
                    "logs-read",
                    &format!("bytes={} truncated={}", view.text.len(), view.truncated),
                );
                status.logs = Some(view);
                Ok(Some(status))
            }
            Command::KillSwitchSet { enabled } => {
                self.tunnel.set_kill_switch(enabled)?;
                Ok(Some(self.status()))
            }
            Command::KillSwitchReconcile => {
                let switch = self.protector.switch_status();
                if switch.requested {
                    self.protector.reconcile();
                } else if switch.blocking {
                    // A previous disarm can leave filters installed while the
                    // user preference is already false. Retry the full tunnel
                    // cleanup path instead of treating requested=false as safe.
                    self.tunnel.set_kill_switch(false)?;
                }
                Ok(Some(self.status()))
            }
            Command::EndpointSet { host, port } => {
                let endpoint = crate::protocol::Endpoint::parse(&host, port).map_err(|_| {
                    Problem::with_message(
                        Code::EndpointUnreachable,
                        "Некорректный адрес VPN-сервера.",
                    )
                })?;
                self.protector.set_endpoint(Some(endpoint));
                if !self.protector.endpoint_ready() {
                    self.protector.set_endpoint(None);
                    return Err(Problem::with_message(
                        Code::EndpointUnreachable,
                        "Не удалось определить адрес VPN-сервера.",
                    ));
                }
                if self.protector.switch_status().requested {
                    self.protector.reconcile();
                }
                Ok(Some(self.status()))
            }
            Command::EndpointClear => {
                // Endpoint clearing can remove an active WFP allowlist. Route
                // it through the tunnel lifecycle so a Failed/Idle tunnel first
                // proves its adapter routes and DNS are restored.
                self.tunnel.set_kill_switch(false)?;
                self.protector.set_endpoint(None);
                Ok(Some(self.status()))
            }
            Command::NetworkRecover => {
                self.protector
                    .network_recover()
                    .map_err(|message| Problem::with_message(Code::KillSwitchFailed, message))?;
                Ok(Some(self.status()))
            }
            Command::Prewarm => {
                self.tunnel.prewarm()?;
                Ok(Some(self.status()))
            }
            Command::TunnelProbe { tunnel } => {
                let probe = self.tunnel.probe(&tunnel)?;
                let mut status = self.status();
                status.probe = Some(probe);
                Ok(Some(status))
            }
            Command::TunnelStart { tunnel } => {
                self.tunnel.start(&tunnel)?;
                Ok(Some(self.status()))
            }
            Command::TunnelStop => {
                self.tunnel.stop()?;
                Ok(Some(self.status()))
            }
            Command::TunnelRepair => {
                self.tunnel.health_tick();
                Ok(Some(self.status()))
            }
        }
    }

    /// Current status, safe to call from any thread and never blocking on a
    /// start or stop in progress.
    pub fn status(&self) -> StatusReport {
        let switch = self.protector.switch_status();
        let filters = self.protector.filters();
        let network = self.protector.tunnel_view();
        let vpn = self.tunnel.report();
        let problem = match (vpn.problem.clone(), self.protector.problem()) {
            (Some(problem), _) => Some(problem),
            (None, problem) => problem,
        };
        let last_error = problem.as_ref().map(|problem| problem.message.clone());
        StatusReport {
            service_version: VERSION.to_string(),
            protocol: PROTOCOL_VERSION,
            engine_ready: self.engine_ready,
            kill_switch: switch,
            network,
            filters,
            vpn,
            probe: None,
            diagnostics: None,
            logs: None,
            problem,
            last_error,
        }
    }

    /// Status plus a redacted technical report.
    pub fn diagnostics(&self) -> StatusReport {
        let mut status = self.status();
        status.diagnostics = Some(diagnostic_text(&status));
        status
    }

    /// Watchdog tick: repair the switch plan and the tunnel.
    pub fn reconcile(&self) {
        let switch = self.protector.switch_status();
        if switch.requested {
            self.protector.reconcile();
        } else if switch.blocking {
            // A failed disarm clears user intent but may leave owned WFP
            // filters. Retry through the tunnel lifecycle so cleanup is
            // completed before those filters are removed.
            if let Err(problem) = self.tunnel.set_kill_switch(false) {
                crate::audit::line(&format!(
                    "kill switch cleanup pending: {}",
                    problem.code
                ));
            }
        }
        self.tunnel.health_tick();
    }

    /// Stops the tunnel and releases the switch for a service shutdown.
    pub fn shutdown(&self) {
        self.tunnel.shutdown();
        // A transient route/DNS or WFP failure gets one more full stop attempt.
        // This path always restores the adapter before removing owned filters.
        if self.protector.switch_status().blocking {
            let _ = self.tunnel.stop();
        }
        if self.protector.switch_status().requested {
            self.protector.reconcile();
        }
    }
}

/// A runtime that may not exist yet.
///
/// The service process must never exit because the privileged runtime could
/// not be built. Windows Filtering Platform depends on services (BFE) that can
/// genuinely be unavailable during startup or after an upgrade, and the old
/// behaviour - report "stopped" and return - left the client with a pipe that
/// was gone and a message telling the user to reinstall. Instead the service
/// stays up, answers every read command with an honest degraded status, and
/// keeps trying to build the runtime in the background.
pub struct RuntimeHost {
    runtime: Mutex<Option<Arc<Runtime>>>,
    problem: Mutex<Option<Problem>>,
    next_attempt: Mutex<Option<Instant>>,
    failures: AtomicU32,
}

/// Backoff after a failed runtime start: short at first, then bounded.
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(30);

impl RuntimeHost {
    /// Creates the host without trying to build the runtime.
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            runtime: Mutex::new(None),
            problem: Mutex::new(None),
            next_attempt: Mutex::new(None),
            failures: AtomicU32::new(0),
        })
    }

    /// Returns the runtime, trying to build it again when it is time.
    pub fn runtime(&self) -> Result<Arc<Runtime>, Problem> {
        if let Ok(guard) = self.runtime.lock() {
            if let Some(runtime) = guard.as_ref() {
                return Ok(Arc::clone(runtime));
            }
        }
        let due = self
            .next_attempt
            .lock()
            .map(|next| next.map(|at| Instant::now() >= at).unwrap_or(true))
            .unwrap_or(true);
        if !due {
            return Err(self
                .problem
                .lock()
                .ok()
                .and_then(|problem| problem.clone())
                .unwrap_or_else(|| Problem::new(Code::ServiceRuntimeUnavailable)));
        }
        match Runtime::start() {
            Ok(runtime) => {
                let runtime = Arc::new(runtime);
                if let Ok(mut guard) = self.runtime.lock() {
                    *guard = Some(Arc::clone(&runtime));
                }
                if let Ok(mut slot) = self.problem.lock() {
                    *slot = None;
                }
                self.failures.store(0, Ordering::SeqCst);
                logging::record("service", logging::Level::Info, "runtime-ready", "");
                Ok(runtime)
            }
            Err(problem) => {
                let failures = self.failures.fetch_add(1, Ordering::SeqCst) + 1;
                let wait = RETRY_MIN.saturating_mul(failures.min(5)).min(RETRY_MAX);
                if let Ok(mut slot) = self.next_attempt.lock() {
                    *slot = Some(Instant::now() + wait);
                }
                logging::record_code(
                    "service",
                    logging::Level::Error,
                    "runtime-failed",
                    &problem.code,
                    &format!("retry in {}s", wait.as_secs()),
                );
                if let Ok(mut slot) = self.problem.lock() {
                    *slot = Some(problem.clone());
                }
                Err(problem)
            }
        }
    }

    /// Executes one command, answering reads even while degraded.
    pub fn handle(&self, command: Command) -> Result<Option<StatusReport>, Failure> {
        match self.runtime() {
            Ok(runtime) => runtime.handle(command),
            Err(problem) => match command {
                Command::Ping => Ok(None),
                Command::Status => Ok(Some(self.status())),
                Command::Diagnostics => Ok(Some(self.diagnostics())),
                Command::Logs { max_bytes } => {
                    let mut status = self.status();
                    status.logs = Some(logging::tail(max_bytes as usize));
                    Ok(Some(status))
                }
                _ => Err(problem),
            },
        }
    }

    /// Current status, degraded when the runtime is missing.
    pub fn status(&self) -> StatusReport {
        if let Ok(runtime) = self.runtime() {
            return runtime.status();
        }
        let (kill_switch, filters, vpn) = empty_report();
        let problem = self.problem.lock().ok().and_then(|problem| problem.clone());
        StatusReport {
            service_version: VERSION.to_string(),
            protocol: PROTOCOL_VERSION,
            engine_ready: false,
            kill_switch,
            network: Default::default(),
            filters,
            vpn,
            probe: None,
            diagnostics: None,
            logs: None,
            last_error: problem.as_ref().map(|problem| problem.message.clone()),
            problem,
        }
    }

    /// Status plus a report, degraded included.
    pub fn diagnostics(&self) -> StatusReport {
        if let Ok(runtime) = self.runtime() {
            return runtime.diagnostics();
        }
        let mut status = self.status();
        let problem = status.problem.clone();
        status.diagnostics = Some(match problem {
            Some(problem) => format!(
                "Приложение: ByMeVPN {}\nПротокол связи: {}\nСлужба загрузилась не полностью.\nКод ошибки: {}\nОшибка: {}\nЧто делать: {}",
                VERSION,
                PROTOCOL_VERSION,
                problem.code,
                problem.message,
                problem.hint
            ),
            None => format!("Приложение: ByMeVPN {VERSION}\nСлужба загружается."),
        });
        status
    }

    /// Watchdog tick; also retries a failed runtime start.
    pub fn reconcile(&self) {
        if let Ok(runtime) = self.runtime() {
            runtime.reconcile();
        }
    }

    /// Shuts the tunnel down if one exists.
    pub fn shutdown(&self) {
        if let Ok(guard) = self.runtime.lock() {
            if let Some(runtime) = guard.as_ref() {
                runtime.shutdown();
            }
        }
    }
}

/// Redacted report for the diagnostics screen.
///
/// Deliberately contains no host name, no address, no token, no user identity
/// and no file path: the user can paste it into a support request. Failure
/// codes are included, because that is what makes a report actionable.
fn diagnostic_text(status: &StatusReport) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Приложение: ByMeVPN {}", status.service_version));
    lines.push(format!("Протокол связи: {}", status.protocol));
    lines.push(format!("VPN: {} ({})", status.vpn.state, status.vpn.detail));
    lines.push(format!("VPN подключён: {}", yes_no(status.vpn.connected)));
    lines.push(format!(
        "Адаптер VPN: {} (MTU {})",
        yes_no(status.vpn.adapter_present),
        status.vpn.mtu
    ));
    lines.push(format!("Маршруты IPv4: {}", yes_no(status.vpn.routes_v4)));
    lines.push(format!("Маршруты IPv6: {}", yes_no(status.vpn.routes_v6)));
    lines.push(format!(
        "Защита IPv6: {}",
        yes_no(status.vpn.ipv6_protected)
    ));
    lines.push(format!("DNS-серверов в VPN: {}", status.vpn.dns_servers));
    lines.push(format!("Время работы: {} с", status.vpn.uptime_seconds));
    lines.push(format!("Восстановлений: {}", status.vpn.restarts));
    lines.push(format!(
        "Защита сети: {} ({})",
        status.kill_switch.state, status.kill_switch.detail
    ));
    lines.push(format!(
        "Правил защиты: {} из {}",
        status.filters.installed, status.filters.expected
    ));
    lines.push(format!(
        "Проверка правил: {}",
        if status.filters.verified {
            "совпала"
        } else {
            "не совпала"
        }
    ));
    if let Some(problem) = &status.problem {
        lines.push(format!("Код ошибки: {}", problem.code));
        lines.push(format!("Ошибка: {}", problem.message));
        lines.push(format!("Что делать: {}", problem.hint));
        if !problem.correlation.is_empty() {
            lines.push(format!("Связь событий: {}", problem.correlation));
        }
        if let Some(detail) = &problem.detail {
            lines.push(format!("Подробности: {detail}"));
        }
    }
    lines.join("\n")
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "да"
    } else {
        "нет"
    }
}

/// Convenience for tests and for the empty report.
pub fn empty_report() -> (KillSwitchView, FilterView, TunnelReport) {
    (
        KillSwitchView {
            state: "disabled".to_string(),
            requested: false,
            blocking: false,
            detail: "Защита выключена.".to_string(),
        },
        FilterView {
            installed: 0,
            expected: 0,
            verified: false,
        },
        TunnelReport::failed(),
    )
}
