//! The service's single source of truth: requested protection, the tunnel it
//! is built around, the installed filter set and the last verified evidence.
//!
//! All privileged calls go through this type, so there is exactly one place
//! that can arm, re-arm or remove the kernel filters. The public interface is
//! `handle(Command)`, which maps a validated typed command to one of those
//! operations and returns the status the client may trust.

use std::net::IpAddr;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::killswitch::plan::{self, Policy};
use crate::killswitch::state::{Event, State};
use crate::netcfg;
use crate::protocol::{
    Command, Endpoint, FilterView, KillSwitchView, StatusReport, TunnelView, PROTOCOL_VERSION,
};
use crate::wfp::{Engine, FilterEvidence};
use crate::VERSION;

/// What the service remembers across restarts. Only the endpoint identity and
/// the user's choice, never tokens or traffic.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Persisted {
    endpoint_host: Option<String>,
    #[serde(default)]
    endpoint_port: u16,
    #[serde(default)]
    requested: bool,
}

struct Inner {
    state: State,
    requested: bool,
    endpoint: Option<Endpoint>,
    endpoints: Vec<IpAddr>,
    luid: Option<u64>,
    evidence: FilterEvidence,
    last_error: Option<String>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            state: State::Disabled,
            requested: false,
            endpoint: None,
            endpoints: Vec::new(),
            luid: None,
            evidence: FilterEvidence {
                installed: 0,
                expected: 0,
                verified: false,
            },
            last_error: None,
        }
    }
}

/// The privileged runtime.
pub struct Runtime {
    inner: Mutex<Inner>,
    engine: Engine,
}

impl Runtime {
    /// Opens the filter engine and restores the previous decision.
    ///
    /// Leftover filters are never assumed to be protection: they are either
    /// rebuilt around the remembered endpoint and verified, or removed.
    pub fn start() -> Result<Self, String> {
        let engine = Engine::open().map_err(|error| {
            crate::audit::line(&format!("engine open failed: {error:?}"));
            "Не удалось получить доступ к защите сети.".to_string()
        })?;
        let own = engine.count_own().unwrap_or(0);
        let persisted = load_state();
        let mut inner = Inner::default();
        inner.luid = netcfg::adapter_luid();

        let endpoint = persisted.as_ref().and_then(|state| {
            match (&state.endpoint_host, state.endpoint_port) {
                (Some(host), port) if port != 0 => Endpoint::parse(host, port).ok(),
                _ => None,
            }
        });
        if let Some(endpoint) = &endpoint {
            inner.endpoints = endpoint.resolve();
            inner.endpoint = Some(endpoint.clone());
        }
        let wanted = persisted
            .as_ref()
            .map(|state| state.requested)
            .unwrap_or(false);

        if wanted && endpoint.is_some() {
            inner.requested = true;
            if own > 0 {
                inner.state = State::Recovering;
            } else {
                inner.state = State::Arming;
            }
        } else if own > 0 {
            // Protection was requested but the endpoint is unknown, or the
            // user had already turned it off before the crash. Stale filters
            // would block the machine with nothing to protect, so they go.
            let _ = engine.remove_all_own();
            inner.state = State::Disabled;
        }
        crate::audit::line(&format!(
            "start: own filters={own} requested={} remembered={}",
            inner.requested,
            endpoint.is_some()
        ));
        let runtime = Self {
            inner: Mutex::new(inner),
            engine,
        };
        if runtime.inner.lock().map(|i| i.requested).unwrap_or(false) {
            runtime.reconcile();
        }
        Ok(runtime)
    }

    /// Executes one validated command.
    pub fn handle(&self, command: Command) -> Result<Option<StatusReport>, String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "Служба защиты недоступна.".to_string())?;
        match command {
            Command::Ping => Ok(None),
            Command::Status => Ok(Some(status_of(&inner))),
            Command::KillSwitchSet { enabled } => {
                if enabled {
                    self.arm(&mut inner)?;
                } else {
                    self.disarm(&mut inner)?;
                }
                Ok(Some(status_of(&inner)))
            }
            Command::KillSwitchReconcile => {
                drop(inner);
                self.reconcile();
                Ok(Some(self.status()))
            }
            Command::EndpointSet { host, port } => {
                let endpoint = Endpoint::parse(&host, port)
                    .map_err(|_| "Некорректный адрес VPN-сервера.".to_string())?;
                let addresses = endpoint.resolve();
                if addresses.is_empty() {
                    return Err("Не удалось определить адрес VPN-сервера.".to_string());
                }
                inner.endpoint = Some(endpoint);
                inner.endpoints = addresses;
                persist(&inner);
                if inner.requested {
                    drop(inner);
                    self.reconcile();
                    return Ok(Some(self.status()));
                }
                Ok(Some(status_of(&inner)))
            }
            Command::EndpointClear => {
                if inner.requested {
                    self.disarm(&mut inner)?;
                }
                inner.endpoint = None;
                inner.endpoints.clear();
                persist(&inner);
                Ok(Some(status_of(&inner)))
            }
            Command::NetworkRecover => {
                let routes = netcfg::remove_adapter_routes().unwrap_or(0);
                let dns = netcfg::reset_adapter_dns();
                crate::audit::line(&format!(
                    "network recover: routes={routes} dns_ok={}",
                    dns.is_ok()
                ));
                Ok(Some(status_of(&inner)))
            }
        }
    }

    /// Repairs the plan when the tunnel or the endpoint changed, and retries a
    /// failed arm. Called by the watchdog and after tunnel changes.
    pub fn reconcile(&self) {
        let mut inner = match self.inner.lock() {
            Ok(inner) => inner,
            Err(_) => return,
        };
        if !inner.requested {
            return;
        }
        let luid = netcfg::adapter_luid();
        let changed = luid != inner.luid;
        inner.luid = luid;
        if changed {
            inner.state = inner.state.apply(if luid.is_none() {
                Event::TunnelLost
            } else {
                Event::TunnelRestored
            });
            crate::audit::line(&format!("tunnel change: present={}", luid.is_some()));
        }
        if !changed && inner.state == State::Active {
            return;
        }
        if inner.endpoints.is_empty() {
            if let Some(endpoint) = &inner.endpoint {
                inner.endpoints = endpoint.resolve();
            }
        }
        let policy = self.policy(&inner);
        let plan = plan::build(&policy);
        match self
            .engine
            .install(&policy, &plan)
            .and_then(|_| self.engine.verify(&plan))
        {
            Ok(evidence) => {
                inner.evidence = evidence.clone();
                if evidence.verified {
                    inner.state = inner.state.apply(Event::PlanVerified);
                    inner.last_error = None;
                } else {
                    inner.state = inner.state.apply(Event::PlanFailed);
                    inner.last_error =
                        Some("Проверка защиты сети не совпала с ожидаемой.".to_string());
                    crate::audit::line(&format!(
                        "verify mismatch: installed={} expected={}",
                        evidence.installed, evidence.expected
                    ));
                }
            }
            Err(error) => {
                inner.state = inner.state.apply(Event::PlanFailed);
                inner.last_error = Some("Не удалось включить защиту сети.".to_string());
                crate::audit::line(&format!("reconcile failed: {error:?}"));
            }
        }
        persisted_state(&inner);
    }

    /// Current status, safe to call from any thread.
    pub fn status(&self) -> StatusReport {
        match self.inner.lock() {
            Ok(inner) => status_of(&inner),
            Err(_) => StatusReport {
                service_version: VERSION.to_string(),
                protocol: PROTOCOL_VERSION,
                kill_switch: KillSwitchView {
                    state: State::Failed.as_str().to_string(),
                    requested: false,
                    blocking: true,
                    detail: State::Failed.detail().to_string(),
                },
                tunnel: TunnelView {
                    adapter_present: false,
                    luid_known: false,
                    endpoint_configured: false,
                    endpoint_addresses: 0,
                },
                filters: FilterView {
                    installed: 0,
                    expected: 0,
                    verified: false,
                },
                last_error: Some("Служба защиты недоступна.".to_string()),
            },
        }
    }

    /// Rebuilds the plan, installs it in one transaction and verifies it.
    fn arm(&self, inner: &mut Inner) -> Result<(), String> {
        if inner.endpoint.is_none() {
            return Err(
                "Сначала подключитесь к VPN: без адреса сервера защита заблокирует интернет."
                    .to_string(),
            );
        }
        inner.requested = true;
        inner.state = inner.state.apply(Event::Enable);
        if inner.endpoints.is_empty() {
            if let Some(endpoint) = &inner.endpoint {
                inner.endpoints = endpoint.resolve();
            }
        }
        let policy = self.policy(inner);
        let plan = plan::build(&policy);
        match self
            .engine
            .install(&policy, &plan)
            .and_then(|_| self.engine.verify(&plan))
        {
            Ok(evidence) => {
                inner.evidence = evidence.clone();
                if evidence.verified {
                    inner.state = inner.state.apply(Event::PlanVerified);
                    inner.last_error = None;
                    persisted_state(inner);
                    crate::audit::line(&format!(
                        "armed: filters={} families=4",
                        evidence.installed
                    ));
                    Ok(())
                } else {
                    inner.state = inner.state.apply(Event::PlanFailed);
                    inner.last_error = Some("Защита включена не полностью.".to_string());
                    Err("Не удалось проверить защиту сети.".to_string())
                }
            }
            Err(error) => {
                inner.state = inner.state.apply(Event::PlanFailed);
                inner.last_error = Some("Не удалось включить защиту сети.".to_string());
                crate::audit::line(&format!("arm failed: {error:?}"));
                Err("Не удалось включить защиту сети.".to_string())
            }
        }
    }

    /// Removes our own filters and confirms the kernel has none left.
    fn disarm(&self, inner: &mut Inner) -> Result<(), String> {
        match self.engine.remove_all_own() {
            Ok(removed) => {
                let remaining = self.engine.count_own().unwrap_or(u32::MAX);
                inner.evidence = FilterEvidence {
                    installed: remaining,
                    expected: 0,
                    verified: remaining == 0,
                };
                inner.requested = false;
                if remaining == 0 {
                    inner.state = State::Disabled;
                    inner.last_error = None;
                    persisted_state(inner);
                    crate::audit::line(&format!("disarmed: removed={removed}"));
                    Ok(())
                } else {
                    inner.state = inner.state.apply(Event::DisableFailed);
                    inner.last_error = Some("Часть правил защиты осталась в системе.".to_string());
                    Err("Не удалось полностью выключить защиту.".to_string())
                }
            }
            Err(error) => {
                inner.state = inner.state.apply(Event::DisableFailed);
                inner.last_error = Some("Не удалось выключить защиту сети.".to_string());
                crate::audit::line(&format!("disarm failed: {error:?}"));
                Err("Не удалось выключить защиту сети.".to_string())
            }
        }
    }

    fn policy(&self, inner: &Inner) -> Policy {
        Policy {
            tunnel_luid: inner.luid,
            endpoints: inner.endpoints.clone(),
            allow_dhcp: true,
            block_dns_bypass: true,
        }
    }
}

fn status_of(inner: &Inner) -> StatusReport {
    StatusReport {
        service_version: VERSION.to_string(),
        protocol: PROTOCOL_VERSION,
        kill_switch: KillSwitchView {
            state: inner.state.as_str().to_string(),
            requested: inner.requested,
            blocking: inner.state.blocking(),
            detail: inner.state.detail().to_string(),
        },
        tunnel: TunnelView {
            adapter_present: inner.luid.is_some(),
            luid_known: inner.luid.is_some(),
            endpoint_configured: inner.endpoint.is_some(),
            endpoint_addresses: inner.endpoints.len() as u32,
        },
        filters: FilterView {
            installed: inner.evidence.installed,
            expected: inner.evidence.expected,
            verified: inner.evidence.verified,
        },
        last_error: inner.last_error.clone(),
    }
}

fn state_path() -> std::path::PathBuf {
    crate::audit::data_dir().join("service-state.json")
}

fn load_state() -> Option<Persisted> {
    let bytes = std::fs::read(state_path()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn persist(inner: &Inner) {
    let value = Persisted {
        endpoint_host: inner
            .endpoint
            .as_ref()
            .map(|endpoint| endpoint.host.clone()),
        endpoint_port: inner
            .endpoint
            .as_ref()
            .map(|endpoint| endpoint.port)
            .unwrap_or(0),
        requested: inner.requested,
    };
    write_state(&value);
}

fn persisted_state(inner: &Inner) {
    persist(inner);
}

fn write_state(value: &Persisted) {
    let path = state_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec(value) {
        let _ = std::fs::write(&path, bytes);
    }
}
