//! The kernel kill switch, as one object.
//!
//! [`Protector`] owns the WFP engine and the only mutable protection state in
//! the process. Both the command dispatcher and the tunnel engine call it, so
//! there is exactly one place that can arm, re-arm or remove filters.
//!
//! Boot policy: our own filters are always removed when the service starts.
//! They can only have survived a crash, and a crash also killed the tunnel, so
//! keeping them would leave the machine without internet and without a VPN —
//! the persistent deadlock this design exists to avoid. Protection is re-armed
//! by the tunnel engine before any traffic flows, never restored blind.

use std::net::IpAddr;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::killswitch::plan::{self, Policy};
use crate::killswitch::state::{Event, State};
use crate::netcfg;
use crate::protocol::{Endpoint, FilterView, KillSwitchView, TunnelView};
use crate::wfp::{Engine, FilterEvidence};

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

/// Owns the filter engine and the requested protection.
pub struct Protector {
    inner: Mutex<Inner>,
    engine: Engine,
}

impl Protector {
    /// Opens the filter engine and clears filters left by an earlier run.
    pub fn start() -> Result<Self, String> {
        let engine = Engine::open().map_err(|error| {
            crate::audit::line(&format!("engine open failed: {error:?}"));
            "Не удалось получить доступ к защите сети.".to_string()
        })?;
        let leftover = engine.count_own().unwrap_or(0);
        let mut inner = Inner::default();
        inner.luid = netcfg::adapter_luid();
        if leftover > 0 {
            match engine.remove_all_own() {
                Ok(removed) => {
                    crate::audit::line(&format!("boot: removed {removed} stale filters"))
                }
                Err(error) => {
                    crate::audit::line(&format!("boot: stale filter removal failed: {error:?}"));
                    inner.state = State::RecoveryRequired;
                    inner.last_error = Some("Часть правил защиты осталась в системе.".to_string());
                }
            }
        }
        Ok(Self {
            inner: Mutex::new(inner),
            engine,
        })
    }

    /// The service's view of the switch, for the status report.
    pub fn switch_status(&self) -> KillSwitchView {
        match self.inner.lock() {
            Ok(inner) => view_of(&inner),
            Err(_) => KillSwitchView {
                state: State::Failed.as_str().to_string(),
                requested: false,
                blocking: true,
                detail: State::Failed.detail().to_string(),
            },
        }
    }

    /// Filter evidence for the status report.
    pub fn filters(&self) -> FilterView {
        self.inner
            .lock()
            .map(|inner| FilterView {
                installed: inner.evidence.installed,
                expected: inner.evidence.expected,
                verified: inner.evidence.verified,
            })
            .unwrap_or(FilterView {
                installed: 0,
                expected: 0,
                verified: false,
            })
    }

    /// Adapter and endpoint facts the switch depends on.
    pub fn tunnel_view(&self) -> TunnelView {
        self.inner
            .lock()
            .map(|inner| TunnelView {
                adapter_present: inner.luid.is_some(),
                luid_known: inner.luid.is_some(),
                endpoint_configured: inner.endpoint.is_some(),
                endpoint_addresses: inner.endpoints.len() as u32,
            })
            .unwrap_or_default()
    }

    /// Last error text, never a Windows code.
    pub fn last_error(&self) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|inner| inner.last_error.clone())
    }

    /// The switch's failure as a structured problem, so the app can act on the
    /// category instead of showing a sentence.
    pub fn problem(&self) -> Option<crate::errors::Problem> {
        let inner = self.inner.lock().ok()?;
        if !matches!(inner.state, State::Failed | State::RecoveryRequired) {
            return None;
        }
        let message = inner
            .last_error
            .clone()
            .unwrap_or_else(|| crate::errors::Code::KillSwitchFailed.message().to_string());
        Some(crate::errors::Problem::with_message(
            crate::errors::Code::KillSwitchFailed,
            message,
        ))
    }

    /// Remembers the endpoint the switch must keep reachable, and resolves it
    /// itself. An unresolvable endpoint is refused rather than guessed.
    pub fn set_endpoint(&self, endpoint: Option<Endpoint>) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        match endpoint {
            Some(endpoint) => {
                inner.endpoints = endpoint.resolve();
                inner.endpoint = Some(endpoint);
                inner.luid = netcfg::adapter_luid();
            }
            None => {
                inner.endpoint = None;
                inner.endpoints.clear();
            }
        }
    }

    /// True when the endpoint is known and at least one address resolved.
    pub fn endpoint_ready(&self) -> bool {
        self.inner
            .lock()
            .map(|inner| inner.endpoint.is_some() && !inner.endpoints.is_empty())
            .unwrap_or(false)
    }

    /// Installs and verifies the full plan.
    pub fn arm(&self) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "Служба защиты недоступна.".to_string())?;
        if inner.endpoint.is_none() {
            return Err(
                "Сначала подключитесь к VPN: без адреса сервера защита заблокирует интернет."
                    .to_string(),
            );
        }
        if inner.endpoints.is_empty() {
            if let Some(endpoint) = &inner.endpoint {
                inner.endpoints = endpoint.resolve();
            }
        }
        if inner.endpoints.is_empty() {
            return Err("Не удалось определить адрес VPN-сервера.".to_string());
        }
        inner.requested = true;
        inner.state = inner.state.apply(Event::Enable);
        inner.luid = netcfg::adapter_luid();
        let policy = policy_of(&inner);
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
                    crate::audit::line(&format!("armed: filters={}", evidence.installed));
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

    /// Removes our filters and confirms the kernel has none left.
    pub fn disarm(&self) -> Result<(), String> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| "Служба защиты недоступна.".to_string())?;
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

    /// Repairs the plan after a tunnel or adapter change. Never disarms.
    pub fn reconcile(&self) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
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
        let policy = policy_of(&inner);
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
    }

    /// Removes ByMeVPN routes and resets adapter DNS. Runs in the privileged
    /// service because the desktop client is intentionally not elevated.
    ///
    /// Housekeeping only: the tunnel start writes its own routes and DNS, so a
    /// cleanup that cannot finish is logged and still reported as done. It used
    /// to fail the whole command, and the client turned that into "Windows
    /// could not restore the network, restart the computer".
    pub fn network_recover(&self) -> Result<(), String> {
        let routes = match netcfg::remove_adapter_routes() {
            Ok(removed) => removed.to_string(),
            Err(error) => {
                crate::audit::line(&format!("network recover: routes left: {error}"));
                "left".to_string()
            }
        };
        // A vanished adapter already has no DNS or routes; a reset failure
        // there is not a reason to keep the client from connecting.
        let dns = netcfg::reset_adapter_dns().is_ok();
        crate::audit::line(&format!("network recover: routes={routes} dns_ok={dns}"));
        Ok(())
    }
}

fn policy_of(inner: &Inner) -> Policy {
    Policy {
        tunnel_luid: inner.luid,
        endpoints: inner.endpoints.clone(),
        allow_dhcp: true,
        block_dns_bypass: true,
    }
}

fn view_of(inner: &Inner) -> KillSwitchView {
    KillSwitchView {
        state: inner.state.as_str().to_string(),
        requested: inner.requested,
        blocking: inner.state.blocking(),
        detail: inner.state.detail().to_string(),
    }
}

/// The persisted shape used only by the diagnostics screen.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectionSummary {
    pub requested: bool,
    pub state: String,
    pub filters: u32,
}
