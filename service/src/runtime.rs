//! The service's command dispatcher and single status source.
//!
//! [`Runtime`] owns the kill switch ([`Protector`]) and the VPN engine
//! ([`Tunnel`]). Every privileged operation in the product is reachable from
//! here and nowhere else: the IPC layer only validates a typed command and
//! hands it over.

use std::sync::Arc;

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
}

impl Runtime {
    /// Opens the filter engine and prepares the tunnel engine.
    pub fn start() -> Result<Self, String> {
        let protector = Arc::new(Protector::start()?);
        let engine_dir = crate::audit::data_dir().join("engine");
        let tunnel = Arc::new(Tunnel::new(engine_dir, Arc::clone(&protector)));
        Ok(Self { protector, tunnel })
    }

    /// Executes one validated command.
    pub fn handle(&self, command: Command) -> Result<Option<StatusReport>, String> {
        match command {
            Command::Ping => Ok(None),
            Command::Status => Ok(Some(self.status())),
            Command::Diagnostics => Ok(Some(self.diagnostics())),
            Command::KillSwitchSet { enabled } => {
                if enabled {
                    self.protector.arm()?;
                } else {
                    self.protector.disarm()?;
                }
                Ok(Some(self.status()))
            }
            Command::KillSwitchReconcile => {
                self.protector.reconcile();
                Ok(Some(self.status()))
            }
            Command::EndpointSet { host, port } => {
                let endpoint = crate::protocol::Endpoint::parse(&host, port)
                    .map_err(|_| "Некорректный адрес VPN-сервера.".to_string())?;
                self.protector.set_endpoint(Some(endpoint));
                if !self.protector.endpoint_ready() {
                    self.protector.set_endpoint(None);
                    return Err("Не удалось определить адрес VPN-сервера.".to_string());
                }
                if self.protector.switch_status().requested {
                    self.protector.reconcile();
                }
                Ok(Some(self.status()))
            }
            Command::EndpointClear => {
                if self.protector.switch_status().requested {
                    self.protector.disarm()?;
                }
                self.protector.set_endpoint(None);
                Ok(Some(self.status()))
            }
            Command::NetworkRecover => {
                self.protector.network_recover();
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
        let last_error = match (vpn.last_error.clone(), self.protector.last_error()) {
            (Some(error), _) => Some(error),
            (None, error) => error,
        };
        StatusReport {
            service_version: VERSION.to_string(),
            protocol: PROTOCOL_VERSION,
            kill_switch: switch,
            network,
            filters,
            vpn,
            probe: None,
            diagnostics: None,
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
        self.protector.reconcile();
        self.tunnel.health_tick();
    }

    /// Stops the tunnel and releases the switch for a service shutdown.
    pub fn shutdown(&self) {
        self.tunnel.shutdown();
        self.protector.reconcile();
    }
}

/// Redacted report for the diagnostics screen.
///
/// Deliberately contains no host name, no address, no token, no user identity
/// and no file path: the user can paste it into a support request.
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
    if let Some(error) = &status.last_error {
        lines.push(format!("Последняя ошибка: {error}"));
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
