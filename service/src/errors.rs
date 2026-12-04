//! Stable, machine-readable failures.
//!
//! Every user-visible failure in the product is one [`Problem`]: a code that
//! never changes meaning, a Russian sentence for the user, a safe action they
//! can take, an optional technical detail that is deliberately free of paths,
//! addresses, tokens and identities, and the correlation id of the command
//! that produced it.
//!
//! The previous release collapsed every transport failure into one sentence
//! ("the service is not installed, reinstall the app") and every engine
//! failure into another ("the VPN server did not start"). A user could not tell
//! a service that was still starting from one that had crashed, and a support
//! engineer could not tell which stage of the tunnel failed. Codes exist so
//! neither has to guess, and so a message can be rewritten without breaking
//! any test, log parser or support script that keys on the code.

use serde::{Deserialize, Serialize};
use std::fmt;

use crate::logging;

/// One failure, as the service reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    /// Stable identifier, e.g. `ENGINE_EXITED_EARLY`.
    pub code: String,
    /// What the user is told.
    pub message: String,
    /// The safe next step for the user.
    pub hint: String,
    /// Correlation id of the operation, for matching GUI and service records.
    pub correlation: String,
    /// Technical detail that is safe to attach to a report. Never a token, a
    /// path, an address or a user identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl Problem {
    /// Builds a problem from a code, with the current correlation id.
    pub fn new(code: Code) -> Self {
        Self {
            code: code.as_str().to_string(),
            message: code.message().to_string(),
            hint: code.hint().to_string(),
            correlation: logging::correlation(),
            detail: None,
        }
    }

    /// Builds a problem with a technical detail.
    pub fn with_detail(code: Code, detail: impl AsRef<str>) -> Self {
        let mut problem = Self::new(code);
        let detail = logging::redact(detail.as_ref());
        problem.detail = Some(detail.chars().take(400).collect());
        problem
    }

    /// Builds a problem with a specific user-facing sentence, keeping the
    /// code's hint and the current correlation id. Used when the engine has a
    /// precise message of its own ("this server returned a bad port") but the
    /// category is still one of the stable codes.
    pub fn with_message(code: Code, message: impl Into<String>) -> Self {
        let mut problem = Self::new(code);
        let message = message.into();
        if !message.trim().is_empty() {
            problem.message = message;
        }
        problem
    }

    /// The same problem carrying a specific correlation id.
    pub fn correlated(mut self, correlation: &str) -> Self {
        self.correlation = correlation.to_string();
        self
    }

    /// True when a retry could plausibly succeed.
    pub fn retryable(&self) -> bool {
        Code::from_str(&self.code).is_some_and(Code::retryable)
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Problem {}

/// A plain `String` from an older call site becomes an internal failure that
/// keeps its Russian sentence instead of being swallowed.
impl From<String> for Problem {
    fn from(message: String) -> Self {
        let mut problem = Self::new(Code::Internal);
        if !message.trim().is_empty() {
            problem.message = message;
        }
        problem
    }
}

impl From<&str> for Problem {
    fn from(message: &str) -> Self {
        Self::from(message.to_string())
    }
}

/// Convenience alias for every fallible operation that reaches the user.
pub type Failure = Problem;

/// The closed set of codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Code {
    // --- service presence and health -------------------------------------
    /// The service registration does not exist.
    ServiceNotInstalled,
    /// The service exists but is stopped.
    ServiceInstalledStopped,
    /// The service is in the middle of starting.
    ServiceStarting,
    /// The service is installed, started, but does not answer.
    ServiceUnresponsive,
    /// The installed service reports a different version than the client.
    ServiceVersionMismatch,
    /// The service is running but its privileged runtime is unavailable.
    ServiceRuntimeUnavailable,
    /// The service refused the client image.
    ServiceRejectedClient,
    /// Windows refused to start the service.
    ServiceStartRefused,
    // --- transport --------------------------------------------------------
    /// The pipe could not be opened at all.
    IpcUnavailable,
    /// The pipe opened but the answer did not arrive in time.
    IpcTimeout,
    /// The service closed the connection unexpectedly.
    IpcClosed,
    /// The two sides do not speak the same protocol version.
    IpcProtocolMismatch,
    // --- engine -----------------------------------------------------------
    /// The pinned core or TUN library is missing.
    EngineMissing,
    /// A pinned binary does not match its hash.
    EngineIntegrityFailed,
    /// The session cannot be turned into a valid configuration.
    EngineConfigInvalid,
    /// The core process could not be started.
    EngineStartFailed,
    /// The core started and exited before it was usable.
    EngineExitedEarly,
    /// The core did not open its local test listener in time.
    EngineProbeTimeout,
    /// Windows did not create the tunnel adapter.
    TunInitializationFailed,
    /// Windows did not apply the tunnel routes.
    RouteConfigurationFailed,
    /// Adapter DNS could not be applied.
    DnsConfigurationFailed,
    /// The endpoint could not be resolved or reached.
    EndpointUnreachable,
    /// The kernel protection could not be armed or verified.
    KillSwitchFailed,
    /// Two operations tried to change the tunnel at the same time.
    ServiceBusy,
    /// The connection was cancelled by the user.
    Cancelled,
    // --- client side ------------------------------------------------------
    /// A check in the client itself failed.
    ClientCheckFailed,
    // --- update -----------------------------------------------------------
    /// Update metadata could not be read.
    UpdateMetadata,
    /// The download did not complete.
    UpdateDownload,
    /// The downloaded file does not match its published hash.
    UpdateIntegrity,
    /// The installer could not be started.
    UpdateLaunch,
    /// The installer ran and failed.
    UpdateInstallFailed,
    /// The new version did not start or did not answer.
    UpdateVerifyFailed,
    /// The previous version was restored after a failed update.
    UpdateRolledBack,
    /// The previous version could not be restored either.
    UpdateRollbackFailed,
    /// Nothing that has its own code.
    Internal,
}

impl Code {
    /// Stable identifier. Changing one is a breaking API change.
    pub fn as_str(self) -> &'static str {
        match self {
            Code::ServiceNotInstalled => "SERVICE_NOT_INSTALLED",
            Code::ServiceInstalledStopped => "SERVICE_STOPPED",
            Code::ServiceStarting => "SERVICE_STARTING",
            Code::ServiceUnresponsive => "SERVICE_UNRESPONSIVE",
            Code::ServiceVersionMismatch => "SERVICE_VERSION_MISMATCH",
            Code::ServiceRuntimeUnavailable => "SERVICE_RUNTIME_UNAVAILABLE",
            Code::ServiceRejectedClient => "SERVICE_REJECTED_CLIENT",
            Code::ServiceStartRefused => "SERVICE_START_REFUSED",
            Code::IpcUnavailable => "IPC_UNAVAILABLE",
            Code::IpcTimeout => "IPC_TIMEOUT",
            Code::IpcClosed => "IPC_CLOSED",
            Code::IpcProtocolMismatch => "IPC_PROTOCOL_MISMATCH",
            Code::EngineMissing => "ENGINE_BINARY_MISSING",
            Code::EngineIntegrityFailed => "ENGINE_INTEGRITY_FAILED",
            Code::EngineConfigInvalid => "ENGINE_CONFIG_INVALID",
            Code::EngineStartFailed => "ENGINE_START_FAILED",
            Code::EngineExitedEarly => "ENGINE_EXITED_EARLY",
            Code::EngineProbeTimeout => "ENGINE_PROBE_TIMEOUT",
            Code::TunInitializationFailed => "TUN_INITIALIZATION_FAILED",
            Code::RouteConfigurationFailed => "ROUTE_CONFIGURATION_FAILED",
            Code::DnsConfigurationFailed => "DNS_CONFIGURATION_FAILED",
            Code::EndpointUnreachable => "ENDPOINT_UNREACHABLE",
            Code::KillSwitchFailed => "KILL_SWITCH_FAILED",
            Code::ServiceBusy => "SERVICE_BUSY",
            Code::Cancelled => "CANCELLED",
            Code::ClientCheckFailed => "CLIENT_CHECK_FAILED",
            Code::UpdateMetadata => "UPDATE_METADATA_FAILED",
            Code::UpdateDownload => "UPDATE_DOWNLOAD_FAILED",
            Code::UpdateIntegrity => "UPDATE_INTEGRITY_FAILED",
            Code::UpdateLaunch => "UPDATE_LAUNCH_FAILED",
            Code::UpdateInstallFailed => "UPDATE_INSTALL_FAILED",
            Code::UpdateVerifyFailed => "UPDATE_VERIFY_FAILED",
            Code::UpdateRolledBack => "UPDATE_ROLLED_BACK",
            Code::UpdateRollbackFailed => "UPDATE_ROLLBACK_FAILED",
            Code::Internal => "INTERNAL",
        }
    }

    /// Parses a code back, so the client can react to behaviour rather than to
    /// a Russian sentence.
    pub fn from_str(code: &str) -> Option<Self> {
        Some(match code {
            "SERVICE_NOT_INSTALLED" => Code::ServiceNotInstalled,
            "SERVICE_STOPPED" => Code::ServiceInstalledStopped,
            "SERVICE_STARTING" => Code::ServiceStarting,
            "SERVICE_UNRESPONSIVE" => Code::ServiceUnresponsive,
            "SERVICE_VERSION_MISMATCH" => Code::ServiceVersionMismatch,
            "SERVICE_RUNTIME_UNAVAILABLE" => Code::ServiceRuntimeUnavailable,
            "SERVICE_REJECTED_CLIENT" => Code::ServiceRejectedClient,
            "SERVICE_START_REFUSED" => Code::ServiceStartRefused,
            "IPC_UNAVAILABLE" => Code::IpcUnavailable,
            "IPC_TIMEOUT" => Code::IpcTimeout,
            "IPC_CLOSED" => Code::IpcClosed,
            "IPC_PROTOCOL_MISMATCH" => Code::IpcProtocolMismatch,
            "ENGINE_BINARY_MISSING" => Code::EngineMissing,
            "ENGINE_INTEGRITY_FAILED" => Code::EngineIntegrityFailed,
            "ENGINE_CONFIG_INVALID" => Code::EngineConfigInvalid,
            "ENGINE_START_FAILED" => Code::EngineStartFailed,
            "ENGINE_EXITED_EARLY" => Code::EngineExitedEarly,
            "ENGINE_PROBE_TIMEOUT" => Code::EngineProbeTimeout,
            "TUN_INITIALIZATION_FAILED" => Code::TunInitializationFailed,
            "ROUTE_CONFIGURATION_FAILED" => Code::RouteConfigurationFailed,
            "DNS_CONFIGURATION_FAILED" => Code::DnsConfigurationFailed,
            "ENDPOINT_UNREACHABLE" => Code::EndpointUnreachable,
            "KILL_SWITCH_FAILED" => Code::KillSwitchFailed,
            "SERVICE_BUSY" => Code::ServiceBusy,
            "CANCELLED" => Code::Cancelled,
            "CLIENT_CHECK_FAILED" => Code::ClientCheckFailed,
            "UPDATE_METADATA_FAILED" => Code::UpdateMetadata,
            "UPDATE_DOWNLOAD_FAILED" => Code::UpdateDownload,
            "UPDATE_INTEGRITY_FAILED" => Code::UpdateIntegrity,
            "UPDATE_LAUNCH_FAILED" => Code::UpdateLaunch,
            "UPDATE_INSTALL_FAILED" => Code::UpdateInstallFailed,
            "UPDATE_VERIFY_FAILED" => Code::UpdateVerifyFailed,
            "UPDATE_ROLLED_BACK" => Code::UpdateRolledBack,
            "UPDATE_ROLLBACK_FAILED" => Code::UpdateRollbackFailed,
            "INTERNAL" => Code::Internal,
            _ => return None,
        })
    }

    /// What the user reads. Plain Russian, no codes, no paths, no jargon.
    pub fn message(self) -> &'static str {
        match self {
            Code::ServiceNotInstalled => {
                "Служба защиты не установлена. Установите приложение заново, чтобы включить VPN."
            }
            Code::ServiceInstalledStopped => "Служба защиты остановлена.",
            Code::ServiceStarting => "Служба защиты запускается.",
            Code::ServiceUnresponsive => "Служба защиты не отвечает.",
            Code::ServiceVersionMismatch => {
                "Служба защиты от другой версии приложения. Нужно обновить приложение целиком."
            }
            Code::ServiceRuntimeUnavailable => {
                "Служба защиты запущена, но не смогла подготовить сеть."
            }
            Code::ServiceRejectedClient => {
                "Служба защиты не узнала это приложение. Переустановите приложение."
            }
            Code::ServiceStartRefused => "Windows не разрешила запустить службу защиты.",
            Code::IpcUnavailable => "Не удалось связаться со службой защиты.",
            Code::IpcTimeout => "Служба защиты слишком долго не отвечает.",
            Code::IpcClosed => "Служба защиты прервала связь.",
            Code::IpcProtocolMismatch => {
                "Приложение и служба защиты разных версий. Установите обновление."
            }
            Code::EngineMissing => "Не хватает компонента VPN. Переустановите приложение.",
            Code::EngineIntegrityFailed => {
                "Компонент VPN повреждён. Запуск остановлен. Переустановите приложение."
            }
            Code::EngineConfigInvalid => {
                "Этот сервер не подходит для подключения. Выберите другой сервер."
            }
            Code::EngineStartFailed => "Не удалось запустить VPN.",
            Code::EngineExitedEarly => "Сервер VPN закрыл соединение при запуске.",
            Code::EngineProbeTimeout => "Сервер VPN не ответил вовремя.",
            Code::TunInitializationFailed => "Windows не создала сетевой адаптер VPN.",
            Code::RouteConfigurationFailed => "Windows не применила маршруты VPN.",
            Code::DnsConfigurationFailed => "Не удалось настроить DNS внутри VPN.",
            Code::EndpointUnreachable => "Сервер VPN недоступен из этой сети.",
            Code::KillSwitchFailed => "Не удалось включить защиту сети.",
            Code::ServiceBusy => "Служба занята другой операцией. Повторите через секунду.",
            Code::Cancelled => "Подключение отменено.",
            Code::ClientCheckFailed => "Проверка не удалась. Попробуйте ещё раз.",
            Code::UpdateMetadata => {
                "Не удалось проверить обновления. Проверьте подключение к интернету."
            }
            Code::UpdateDownload => "Не удалось скачать обновление. Попробуйте ещё раз.",
            Code::UpdateIntegrity => "Обновление скачалось с ошибкой и было отменено.",
            Code::UpdateLaunch => "Не удалось запустить установку обновления.",
            Code::UpdateInstallFailed => "Установка обновления не завершилась.",
            Code::UpdateVerifyFailed => "Новая версия не запустилась.",
            Code::UpdateRolledBack => "Обновление не удалось, предыдущая версия восстановлена.",
            Code::UpdateRollbackFailed => {
                "Обновление не удалось, и восстановить предыдущую версию не получилось."
            }
            Code::Internal => "Что-то пошло не так. Попробуйте ещё раз.",
        }
    }

    /// The safe next step. Never "run as administrator", never a command line.
    pub fn hint(self) -> &'static str {
        match self {
            Code::ServiceInstalledStopped | Code::ServiceStarting => {
                "Подождите несколько секунд и повторите."
            }
            Code::ServiceNotInstalled => {
                "Запустите установщик ByMeVPN ещё раз — он восстановит службу и компоненты VPN."
            }
            Code::ServiceUnresponsive => {
                "Подождите несколько секунд. Если не поможет, перезагрузите компьютер."
            }
            Code::ServiceVersionMismatch | Code::IpcProtocolMismatch => {
                "Установите обновление целиком: приложение и служба обновляются вместе."
            }
            Code::ServiceRuntimeUnavailable => {
                "Перезагрузите компьютер. Если не поможет, пришлите отчёт диагностики."
            }
            Code::ServiceRejectedClient => {
                "Запустите установщик ещё раз. Он заново зарегистрирует это приложение."
            }
            Code::ServiceStartRefused => "Перезагрузите компьютер и попробуйте снова.",
            Code::IpcUnavailable | Code::IpcTimeout | Code::IpcClosed => {
                "Повторите попытку. Если не поможет, перезагрузите компьютер."
            }
            Code::EngineMissing | Code::EngineIntegrityFailed | Code::ServiceBusy => {
                "Запустите установщик ещё раз, он восстановит компоненты VPN."
            }
            Code::EngineConfigInvalid | Code::EndpointUnreachable => {
                "Выберите другой сервер или другую страну."
            }
            Code::EngineStartFailed
            | Code::EngineExitedEarly
            | Code::EngineProbeTimeout
            | Code::TunInitializationFailed
            | Code::RouteConfigurationFailed
            | Code::DnsConfigurationFailed => "Нажмите «Повторить» или выберите другой сервер.",
            Code::KillSwitchFailed => {
                "Отключите защиту сети, подключитесь заново и включите её снова."
            }
            Code::Cancelled => "Можно подключиться снова в любой момент.",
            Code::ClientCheckFailed | Code::Internal => "Повторите попытку.",
            Code::UpdateMetadata | Code::UpdateDownload => {
                "Проверьте интернет и нажмите «Повторить»."
            }
            Code::UpdateIntegrity | Code::UpdateLaunch | Code::UpdateInstallFailed => {
                "Скачайте установщик с сайта и запустите его вручную."
            }
            Code::UpdateVerifyFailed | Code::UpdateRolledBack => {
                "Всё работает на предыдущей версии. Попробуйте обновление позже."
            }
            Code::UpdateRollbackFailed => {
                "Скачайте установщик с сайта и установите ByMeVPN заново."
            }
        }
    }

    /// True when repeating the same operation could succeed without the user
    /// changing anything.
    pub fn retryable(self) -> bool {
        matches!(
            self,
            Code::ServiceStarting
                | Code::ServiceUnresponsive
                | Code::IpcUnavailable
                | Code::IpcTimeout
                | Code::IpcClosed
                | Code::ServiceBusy
                | Code::EngineProbeTimeout
                | Code::EndpointUnreachable
                | Code::UpdateMetadata
                | Code::UpdateDownload
        )
    }

    /// Component name used on the log line.
    pub fn component(self) -> &'static str {
        match self {
            Code::ServiceNotInstalled
            | Code::ServiceInstalledStopped
            | Code::ServiceStarting
            | Code::ServiceUnresponsive
            | Code::ServiceVersionMismatch
            | Code::ServiceRuntimeUnavailable
            | Code::ServiceRejectedClient
            | Code::ServiceStartRefused => "service",
            Code::IpcUnavailable
            | Code::IpcTimeout
            | Code::IpcClosed
            | Code::IpcProtocolMismatch => "ipc",
            Code::EngineMissing
            | Code::EngineIntegrityFailed
            | Code::EngineConfigInvalid
            | Code::EngineStartFailed
            | Code::EngineExitedEarly
            | Code::EngineProbeTimeout
            | Code::TunInitializationFailed
            | Code::RouteConfigurationFailed
            | Code::DnsConfigurationFailed
            | Code::EndpointUnreachable
            | Code::KillSwitchFailed => "engine",
            Code::UpdateMetadata
            | Code::UpdateDownload
            | Code::UpdateIntegrity
            | Code::UpdateLaunch
            | Code::UpdateInstallFailed
            | Code::UpdateVerifyFailed
            | Code::UpdateRolledBack
            | Code::UpdateRollbackFailed => "update",
            _ => "client",
        }
    }
}

/// Records a problem once, at error level, and returns it.
pub fn report(code: Code, detail: impl AsRef<str>) -> Problem {
    let problem = Problem::with_detail(code, detail);
    logging::record_code(
        code.component(),
        logging::Level::Error,
        "operation-failed",
        code.as_str(),
        problem.detail.as_deref().unwrap_or(""),
    );
    problem
}

/// Records a problem without a technical detail.
pub fn fail(code: Code) -> Problem {
    logging::record_code(
        code.component(),
        logging::Level::Error,
        "operation-failed",
        code.as_str(),
        &problem_message(code),
    );
    Problem::new(code)
}

fn problem_message(code: Code) -> String {
    code.message().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &[Code] = &[
        Code::ServiceNotInstalled,
        Code::ServiceInstalledStopped,
        Code::ServiceStarting,
        Code::ServiceUnresponsive,
        Code::ServiceVersionMismatch,
        Code::ServiceRuntimeUnavailable,
        Code::ServiceRejectedClient,
        Code::ServiceStartRefused,
        Code::IpcUnavailable,
        Code::IpcTimeout,
        Code::IpcClosed,
        Code::IpcProtocolMismatch,
        Code::EngineMissing,
        Code::EngineIntegrityFailed,
        Code::EngineConfigInvalid,
        Code::EngineStartFailed,
        Code::EngineExitedEarly,
        Code::EngineProbeTimeout,
        Code::TunInitializationFailed,
        Code::RouteConfigurationFailed,
        Code::DnsConfigurationFailed,
        Code::EndpointUnreachable,
        Code::KillSwitchFailed,
        Code::ServiceBusy,
        Code::Cancelled,
        Code::ClientCheckFailed,
        Code::UpdateMetadata,
        Code::UpdateDownload,
        Code::UpdateIntegrity,
        Code::UpdateLaunch,
        Code::UpdateInstallFailed,
        Code::UpdateVerifyFailed,
        Code::UpdateRolledBack,
        Code::UpdateRollbackFailed,
        Code::Internal,
    ];

    #[test]
    fn every_code_round_trips_and_is_unique() {
        let mut seen = Vec::new();
        for code in ALL {
            let text = code.as_str();
            assert!(!seen.contains(&text), "duplicate {text}");
            seen.push(text);
            assert_eq!(Code::from_str(text), Some(*code));
            assert!(
                text.chars().all(|c| c.is_ascii_uppercase() || c == '_'),
                "{text}"
            );
        }
        assert_eq!(seen.len(), ALL.len());
    }

    #[test]
    fn every_message_is_plain_russian_without_internals() {
        for code in ALL {
            let message = code.message();
            assert!(message.ends_with('.'), "{message}");
            for leak in ["0x", "pipe", "\\", ".exe", "http", "SERVICE_", "IPC_"] {
                assert!(!message.contains(leak), "{message} leaks {leak}");
            }
            let hint = code.hint();
            assert!(!hint.is_empty(), "{:?}", code);
            assert!(!hint.contains("администратор"), "{hint}");
        }
    }

    #[test]
    fn a_plain_string_keeps_its_sentence_but_gains_a_code() {
        let problem = Problem::from("Сервер занят.".to_string());
        assert_eq!(problem.code, "INTERNAL");
        assert_eq!(problem.message, "Сервер занят.");
        assert!(!problem.hint.is_empty());
    }

    #[test]
    fn details_are_redacted_and_bounded() {
        let problem =
            Problem::with_detail(Code::EngineExitedEarly, "token=abcdef password=hunter2");
        let detail = problem.detail.unwrap();
        assert!(!detail.contains("abcdef"), "{detail}");
        assert!(!detail.contains("hunter2"), "{detail}");
        let long = Problem::with_detail(Code::Internal, "x".repeat(2000));
        assert!(long.detail.unwrap().chars().count() <= 400);
    }

    #[test]
    fn retryable_codes_are_the_transient_ones() {
        assert!(Code::ServiceStarting.retryable());
        assert!(Code::IpcUnavailable.retryable());
        assert!(!Code::ServiceNotInstalled.retryable());
        assert!(!Code::EngineIntegrityFailed.retryable());
        assert!(!Code::UpdateIntegrity.retryable());
    }
}
