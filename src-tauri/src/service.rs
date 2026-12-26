use self::billing::payment_url_is_allowed;
use self::catalog::mobile_plan_duration;
use crate::api_transport::{send_to_bases, API_BASES};
use crate::egress::{verify_tunnel_path, TunnelProof};
use bymevpn_service::tunnel::config::supports_windows_session;
use keyring::Entry;
use reqwest::{Client, Method, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::Duration,
};
use tauri::{AppHandle, Manager, State};
use url::Url;
use uuid::Uuid;

const KEYRING_SERVICE: &str = "ByMeVPN";
const ACCESS_KEY: &str = "access_token";
const REFRESH_KEY: &str = "refresh_token";
const PENDING_PAYMENT_KEY: &str = "pending_payment";
const TELEGRAM_PROFILE_KEY: &str = "telegram_profile";
const TELEGRAM_STATUS_KEY: &str = "telegram_subscription_status";
const TELEGRAM_SUBSCRIPTION_KEY: &str = "telegram_subscription_url";
static REFRESH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
// Changes only when the signed-in account is replaced or cleared, not when
// its access token rotates. Protected requests retain this identity on retry.
static AUTH_GENERATION: AtomicU64 = AtomicU64::new(0);
// Set by the UI while a connect attempt is still running. Each stage of
// vpn_start_inner checks it between awaits so a slow server can be abandoned
// instead of forcing the user to wait for the whole handoff.
static CANCEL_CONNECT: AtomicBool = AtomicBool::new(false);
static SETTINGS_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
// reqwest::Client is internally pooled and inexpensive to clone. Avoid a new
// TLS/DNS connection pool and new X-HWID file reads for every API request.
static API_CLIENT: OnceLock<Client> = OnceLock::new();
pub struct ActiveTunnel {
    /// Endpoint the service keeps reachable while protection is armed.
    pub host: String,
    pub endpoint_port: u16,
    pub started_at: std::time::Instant,
    pub _node_code: String,
    pub server_name: String,
    pub country: String,
    pub server_ip: String,
    pub last_egress_probe: std::time::Instant,
    /// A physical network switch invalidates the last proof immediately; the
    /// next status poll probes instead of waiting out the 20 s window.
    pub force_egress_probe: bool,
    pub cached_ping_ms: u32,
    pub baseline_ip: Option<std::net::IpAddr>,
    pub egress_verified: bool,
    /// Windows has no usable IPv6 path outside the tunnel, or the TUN owns it.
    pub ipv6_protected: bool,
    /// Probe misses are diagnostic only; restart ownership stays in the service.
    pub failed_health_probes: u8,
    pub probe_port: u16,
    pub probe_password: String,
    pub last_tunnel_proof: TunnelProof,
}

pub fn cleanup_stale_server_ping_configs(app_dir: &std::path::Path) {
    let Ok(entries) = fs::read_dir(app_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_probe_config = path
            .extension()
            .is_some_and(|extension| extension == "json")
            && path
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("server-ping-"));
        if is_probe_config {
            let _ = fs::remove_file(path);
        }
    }
}

const CONNECTION_CANCELLED: &str = "Подключение отменено.";

fn connect_cancelled() -> bool {
    CANCEL_CONNECT.load(Ordering::SeqCst)
}

fn cancellation_requested() -> Result<(), String> {
    if connect_cancelled() {
        Err(CONNECTION_CANCELLED.into())
    } else {
        Ok(())
    }
}

/// Resolves as soon as the user cancels the connect attempt in progress.
async fn wait_for_connect_cancel() {
    while !connect_cancelled() {
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

/// The user can abandon a connect attempt at any stage. The pending
/// `vpn_start` then returns this as a plain message and restores networking.
#[tauri::command]
pub async fn vpn_cancel_connect(state: State<'_, AppState>) -> Result<(), String> {
    CANCEL_CONNECT.store(true, Ordering::SeqCst);
    // No attempt holds the gate: clear the flag so the next connect is clean.
    if state.connection_gate.try_lock().is_ok() {
        CANCEL_CONNECT.store(false, Ordering::SeqCst);
    }
    Ok(())
}

pub fn should_restart_after_health_probe(
    proof: TunnelProof,
    _path_ready: bool,
    consecutive_failures: &mut u8,
) -> bool {
    // A missed Internet probe is not evidence that the tunnel stopped. The
    // privileged service independently checks its process, adapter and routes
    // and owns ordinary repair. Only a proven routing bypass is fail-closed.
    *consecutive_failures = 0;
    proof == TunnelProof::RoutingBypass
}

/// True when a service status read observed a tunnel operation in flight.
/// These states are neither "connected" nor "disconnected": callers must not
/// launch another session or clear the current one from this observation.
pub fn tunnel_lifecycle_is_pending(connected: bool, state: &str) -> bool {
    !connected && matches!(state, "probing" | "stopping")
}

#[derive(Default)]
pub struct AppState {
    pub tunnel: Mutex<Option<ActiveTunnel>>,
    // Serialize connect/disconnect across network requests and Xray startup.
    pub connection_gate: tokio::sync::Mutex<()>,
    // Prevent overlapping watchdog/UI egress checks from racing each other.
    pub status_probe_gate: tokio::sync::Mutex<()>,
    // Native OAuth sessions must not overlap and confuse browser callbacks.
    pub google_gate: tokio::sync::Mutex<()>,
    // One Telegram session is allowed to authorize this desktop process at a time.
    pub telegram_ticket: Mutex<Option<(String, u64)>>,
    /// Keeps the last successfully selected node so transient tunnel failures
    /// can be retried without treating a failed first connection as recovery.
    pub reconnect: Mutex<ReconnectState>,
    /// A failed startup/exit cleanup must remain visible to status polling
    /// until a later scoped recovery succeeds. Shared so the background
    /// cleanup can clear it once it has actually finished.
    pub network_recovery_required: Arc<Mutex<bool>>,
}

/// Time since this process first needed the reconnect scheduler. Keeping the
/// scheduler on relative monotonic durations makes its state easy to test
/// without sleeping or reading wall-clock time.
pub(crate) fn reconnect_clock_now() -> Duration {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed()
}

#[derive(Default)]
pub struct ReconnectState {
    armed: bool,
    node_code: Option<String>,
    attempt: usize,
    next_attempt: Option<Duration>,
}

impl ReconnectState {
    pub fn permits_retry(&self, enabled: bool, node_code: &Option<String>) -> bool {
        enabled && self.armed && &self.node_code == node_code
    }

    pub fn connected(&mut self, node_code: String) {
        self.armed = true;
        self.node_code = Some(node_code);
        self.attempt = 0;
        self.next_attempt = None;
    }

    pub fn manually_stopped(&mut self) {
        self.armed = false;
        self.node_code = None;
        self.attempt = 0;
        self.next_attempt = None;
    }

    pub fn due_node(&mut self, enabled: bool, now: Duration) -> Option<String> {
        const RETRY_DELAYS: [std::time::Duration; 5] = [
            Duration::from_secs(2),
            Duration::from_secs(4),
            Duration::from_secs(8),
            Duration::from_secs(16),
            Duration::from_secs(30),
        ];
        if !enabled || !self.armed {
            self.next_attempt = None;
            return None;
        }
        let node_code = self.node_code.clone()?;
        let due = match self.next_attempt {
            Some(next) => now >= next,
            None => {
                self.next_attempt = Some(now + RETRY_DELAYS[0]);
                false
            }
        };
        if !due {
            return None;
        }
        self.attempt = self.attempt.saturating_add(1);
        let delay = RETRY_DELAYS[self.attempt.min(RETRY_DELAYS.len() - 1)];
        self.next_attempt = Some(now + delay);
        Some(node_code)
    }

    /// A network switch or a restored link invalidates the backoff built up
    /// while the old path was down: retry on the next tick instead of waiting
    /// out a delay that was earned by a network that no longer exists.
    pub fn retry_now(&mut self) {
        if !self.armed {
            return;
        }
        self.attempt = 0;
        self.next_attempt = Some(Duration::ZERO);
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TunnelMetrics {
    pub connected: bool,
    #[serde(default)]
    pub verified: bool,
    /// IPv6 either does not exist on the physical link or is carried by TUN.
    #[serde(default)]
    pub ipv6_protected: bool,
    /// Runtime process and a verified VPN path are separate states.
    #[serde(default)]
    pub proof: String,
    pub connected_seconds: u64,
    pub download_mbps: f64,
    pub upload_mbps: f64,
    pub ping_ms: u32,
    pub server_name: String,
    pub country: String,
    pub ip: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct UserProfile {
    #[serde(default, alias = "user_id")]
    pub id: Value,
    #[serde(default, deserialize_with = "null_string_as_empty")]
    pub email: String,
    #[serde(default, deserialize_with = "null_string_as_empty")]
    pub name: String,
    #[serde(default, alias = "is_google")]
    pub is_google: bool,
    #[serde(default)]
    pub created_at: Option<String>,
}

fn null_string_as_empty<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Subscription {
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub plan_code: Option<String>,
    #[serde(default)]
    pub plan_name: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub seconds_remaining: i64,
    #[serde(default)]
    pub trial_available: bool,
    #[serde(default)]
    pub trial_unavailable_reason: Option<String>,
    #[serde(default)]
    pub max_devices: i64,
    #[serde(default)]
    pub active_devices: i64,
    #[serde(default)]
    pub auto_renew: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AuthResult {
    pub user: UserProfile,
    pub subscription: Option<Subscription>,
}

fn http(_app: &AppHandle) -> Result<Client, String> {
    if let Some(client) = API_CLIENT.get() {
        return Ok(client.clone());
    }
    Client::builder()
        .user_agent(concat!("ByMeVPN-Windows/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .inspect(|client| {
            let _ = API_CLIENT.set(client.clone());
        })
        .map_err(|e| format!("Не удалось настроить соединение с API: {e}"))
}

fn entry(name: &str) -> Result<Entry, String> {
    Entry::new(KEYRING_SERVICE, name).map_err(|e| format!("Windows Credential Manager: {e}"))
}

fn read_secret(name: &str) -> Option<String> {
    entry(name).ok()?.get_password().ok()
}

fn save_secret(name: &str, value: &str) -> Result<(), String> {
    entry(name)?
        .set_password(value)
        .map_err(|e| format!("Не удалось сохранить токен в Windows Credential Manager: {e}"))
}

fn clear_secrets() {
    AUTH_GENERATION.fetch_add(1, Ordering::SeqCst);
    for key in [
        ACCESS_KEY,
        REFRESH_KEY,
        PENDING_PAYMENT_KEY,
        TELEGRAM_PROFILE_KEY,
        TELEGRAM_STATUS_KEY,
        TELEGRAM_SUBSCRIPTION_KEY,
    ] {
        if let Ok(e) = entry(key) {
            let _ = e.delete_credential();
        }
    }
}

fn clear_pending_payment() {
    if let Ok(entry) = entry(PENDING_PAYMENT_KEY) {
        let _ = entry.delete_credential();
    }
}

#[tauri::command]
pub fn get_pending_payment() -> Option<Value> {
    read_secret(ACCESS_KEY)?;
    let raw = read_secret(PENDING_PAYMENT_KEY)?;
    let pending: Value = serde_json::from_str(&raw).ok()?;
    let code = pending.get("plan_code")?.as_str()?;
    let devices = pending.get("devices")?.as_i64()?;
    let invoice = pending.get("invoice_id")?.as_str()?;
    let url = pending.get("payment_url")?.as_str()?;
    let request_id = pending.get("request_id")?.as_str()?;
    if mobile_plan_duration(code, devices).is_none()
        || invoice.is_empty()
        || invoice.len() > 128
        || !invoice
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        || request_id.is_empty()
        || request_id.len() > 128
        || !request_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        || !payment_url_is_allowed(url)
    {
        return None;
    }
    Some(pending)
}

fn clear_telegram_session() {
    for key in [
        TELEGRAM_PROFILE_KEY,
        TELEGRAM_STATUS_KEY,
        TELEGRAM_SUBSCRIPTION_KEY,
    ] {
        if let Ok(e) = entry(key) {
            let _ = e.delete_credential();
        }
    }
}

fn install_id(app: &AppHandle) -> Result<String, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("install-id");
    if let Ok(id) = fs::read_to_string(&path) {
        let id = id.trim();
        if !id.is_empty() && id.len() < 80 {
            return Ok(id.to_owned());
        }
    }
    let id = Uuid::new_v4().to_string();
    fs::write(path, &id).map_err(|e| e.to_string())?;
    Ok(id)
}

fn api_error(status: StatusCode, value: &Value) -> String {
    let detail = value.get("detail").unwrap_or(value);
    let nested = detail.get("error").unwrap_or(detail);
    let code = nested.get("code").and_then(Value::as_str).unwrap_or("");
    let message = nested
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| detail.as_str())
        .unwrap_or("Запрос к ByMeVPN API завершился ошибкой.");
    if code.is_empty() {
        format!("{message} (HTTP {})", status.as_u16())
    } else {
        format!("{message} [{code}] (HTTP {})", status.as_u16())
    }
}

fn api_transport_error(error: &reqwest::Error, purpose: &str) -> String {
    let reason = if error.is_timeout() {
        "истекло время ожидания ответа"
    } else if error.is_connect() {
        "не удалось установить защищённое TLS-соединение"
    } else {
        "ошибка сетевого обмена"
    };
    format!("{purpose}: {reason}. Проверьте доступность API и повторите попытку.")
}

#[derive(Debug)]
enum RefreshError {
    InvalidSession,
    Unavailable(String),
}

fn refresh_status_invalidates_session(status: StatusCode) -> bool {
    // ByMeVPN's refresh endpoint uses 401 for an expired/revoked credential
    // and 503 for temporary backend/DB failures. A 403 is not proof that the
    // refresh token is invalid, so never erase the locally saved session.
    status == StatusCode::UNAUTHORIZED
}

async fn refresh(client: &Client) -> Result<(), RefreshError> {
    let token = read_secret(REFRESH_KEY).ok_or(RefreshError::InvalidSession)?;
    let response = send_to_bases(
        client,
        &API_BASES,
        Method::POST,
        "/auth/refresh",
        Some(&json!({"refresh": token})),
        None,
        None,
    )
    .await
    .map_err(|error| {
        RefreshError::Unavailable(api_transport_error(
            &error,
            "Не удалось обновить сеанс ByMeVPN",
        ))
    })?;
    let status = response.status();
    let value: Value = response.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(if refresh_status_invalidates_session(status) {
            RefreshError::InvalidSession
        } else {
            RefreshError::Unavailable(api_error(status, &value))
        });
    }
    let access = value
        .get("access")
        .or_else(|| value.get("access_token"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let next_refresh = value
        .get("refresh")
        .or_else(|| value.get("refresh_token"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if access.is_empty() {
        return Err(RefreshError::Unavailable(
            "Сервер не вернул токен доступа.".into(),
        ));
    }
    // Rotate refresh first; never keep a partially updated token pair.
    if !next_refresh.is_empty() {
        if let Err(error) = save_secret(REFRESH_KEY, next_refresh) {
            clear_secrets();
            return Err(RefreshError::Unavailable(error));
        }
    }
    if let Err(error) = save_secret(ACCESS_KEY, access) {
        clear_secrets();
        return Err(RefreshError::Unavailable(error));
    }
    Ok(())
}

async fn request(
    app: &AppHandle,
    method: Method,
    path: &str,
    body: Option<Value>,
    auth: bool,
    retried: bool,
) -> Result<Value, String> {
    request_in_session(app, method, path, body, auth, retried, None).await
}

fn require_same_session(expected: u64, current: u64) -> Result<(), String> {
    if expected != current {
        return Err("Аккаунт изменился во время запроса. Повторите действие.".into());
    }
    Ok(())
}

async fn request_in_session(
    app: &AppHandle,
    method: Method,
    path: &str,
    body: Option<Value>,
    auth: bool,
    retried: bool,
    expected_generation: Option<u64>,
) -> Result<Value, String> {
    let client = http(app)?;
    let (token, generation) = if auth {
        let _guard = REFRESH_LOCK.lock().await;
        let generation = AUTH_GENERATION.load(Ordering::SeqCst);
        if let Some(expected) = expected_generation {
            require_same_session(expected, generation)?;
        }
        (
            Some(read_secret(ACCESS_KEY).ok_or("Сначала войдите в ByMeVPN.")?),
            Some(generation),
        )
    } else {
        (None, None)
    };
    let device_id = if path == "/servers" || (path == "/vpn/session" && method == Method::POST) {
        Some(install_id(app)?)
    } else {
        None
    };
    let response = send_to_bases(
        &client,
        &API_BASES,
        method.clone(),
        path,
        body.as_ref(),
        token.as_deref(),
        device_id.as_deref(),
    )
    .await
    .map_err(|error| api_transport_error(&error, "Не удалось связаться с ByMeVPN API"))?;
    let status = response.status();
    let data: Value = if status == StatusCode::NO_CONTENT {
        Value::Null
    } else {
        response.json().await.unwrap_or(Value::Null)
    };
    if status == StatusCode::UNAUTHORIZED && auth && !retried {
        {
            let _guard = REFRESH_LOCK.lock().await;
            require_same_session(generation.unwrap(), AUTH_GENERATION.load(Ordering::SeqCst))?;
            // A different request may already have refreshed the same expired token.
            if read_secret(ACCESS_KEY) == token {
                match refresh(&client).await {
                    Ok(()) => {}
                    Err(RefreshError::InvalidSession) => {
                        clear_secrets();
                        return Err("Сеанс истёк. Войдите в аккаунт снова.".into());
                    }
                    Err(RefreshError::Unavailable(message)) => return Err(message),
                }
            }
        }
        return Box::pin(request_in_session(
            app, method, path, body, true, true, generation,
        ))
        .await;
    }
    if let Some(generation) = generation {
        require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    }
    if !status.is_success() {
        return Err(api_error(status, &data));
    }
    let _ = app;
    Ok(data)
}

// Mirror Android's device-limit fallback when the backend omits max_devices.
fn normalized_subscription_value(value: &Value) -> Value {
    let mut result = value.clone();
    if result
        .get("max_devices")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        <= 0
    {
        let from_code = result
            .get("plan_code")
            .and_then(Value::as_str)
            .and_then(|code| code.rsplit_once("_d"))
            .and_then(|(_, suffix)| suffix.parse::<i64>().ok())
            .filter(|count| matches!(count, 2 | 5 | 10));
        if let Some(limit) = from_code {
            result["max_devices"] = json!(limit);
        }
    }
    result
}

fn parse_auth(value: &Value) -> Result<AuthResult, String> {
    let access = value
        .get("access")
        .or_else(|| value.get("access_token"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let refresh = value
        .get("refresh")
        .or_else(|| value.get("refresh_token"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if access.is_empty() || refresh.is_empty() {
        return Err("Ответ сервера не содержит необходимые токены.".into());
    }
    let user_value = value.get("user").unwrap_or(value);
    let mut user: UserProfile = serde_json::from_value(user_value.clone())
        .map_err(|e| format!("Некорректный профиль пользователя: {e}"))?;
    if user.name.trim().is_empty() {
        user.name = user
            .email
            .split('@')
            .next()
            .unwrap_or("ByMeVPN")
            .to_string();
    }
    Ok(AuthResult {
        user,
        subscription: value
            .get("subscription")
            .and_then(|v| serde_json::from_value(normalized_subscription_value(v)).ok()),
    })
}

async fn store_auth(value: Value, generation: u64) -> Result<AuthResult, String> {
    let parsed = parse_auth(&value)?;
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    AUTH_GENERATION.fetch_add(1, Ordering::SeqCst);
    // A newly authenticated identity must not inherit another account's invoice.
    clear_pending_payment();
    // Fail closed on partial Credential Manager failures: a new access token
    // must never be paired with the previous account's refresh token.
    let access = value["access"]
        .as_str()
        .or_else(|| value["access_token"].as_str())
        .unwrap_or("");
    let refresh = value["refresh"]
        .as_str()
        .or_else(|| value["refresh_token"].as_str())
        .unwrap_or("");
    if let Err(error) =
        save_secret(REFRESH_KEY, refresh).and_then(|_| save_secret(ACCESS_KEY, access))
    {
        clear_secrets();
        return Err(error);
    }
    clear_telegram_session();
    Ok(parsed)
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TelegramSessionInit {
    pub session_token: String,
    pub bot_url: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct TelegramCheckResult {
    pub status: String,
    pub auth: Option<AuthResult>,
}

mod auth;
mod billing;
mod catalog;
mod desktop;
mod settings;
#[cfg(test)]
mod tests;
mod tunnel;

pub(crate) use auth::*;
pub(crate) use billing::*;
pub(crate) use catalog::*;
pub(crate) use desktop::*;
pub(crate) use settings::*;
pub use tunnel::select_fastest_server_latency;
pub(crate) use tunnel::*;
