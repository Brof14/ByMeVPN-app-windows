use crate::api_transport::{send_to_bases, API_BASES};
use crate::egress::{preflight_xray_server, verify_tunnel_path, TunnelProof};
use crate::tun_config::{
    add_attestation_http_inbound, build_tun_config_split, preflight_attestation_config,
    supports_windows_session,
};
use crate::tunnel_runtime::verify_runtime;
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

#[cfg(windows)]
use std::os::windows::process::CommandExt;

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
// A successful preflight proves the selected server config end to end. Keeping
// that proof for a few minutes lets a reconnect skip a whole extra Xray process
// and a second HTTPS round trip while staying bounded to one server config.
static PREFLIGHT_CACHE: OnceLock<Mutex<HashMap<String, std::time::Instant>>> = OnceLock::new();
const PREFLIGHT_CACHE_TTL: Duration = Duration::from_secs(1200);

fn preflight_cache_hit(key: &str) -> bool {
    let now = std::time::Instant::now();
    PREFLIGHT_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map(|mut entries| {
            entries.retain(|_, seen| now.saturating_duration_since(*seen) < PREFLIGHT_CACHE_TTL);
            entries.contains_key(key)
        })
        .unwrap_or(false)
}

fn remember_preflight(key: String) {
    if let Ok(mut entries) = PREFLIGHT_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
    {
        entries.insert(key, std::time::Instant::now());
    }
}

pub struct ActiveTunnel {
    pub child: std::process::Child,
    #[cfg(windows)]
    pub _job: crate::windows_job::ChildJob,
    pub config_path: PathBuf,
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
    /// Transient public probe failures are tolerated before restarting Xray.
    pub failed_health_probes: u8,
    pub probe_port: u16,
    pub probe_password: String,
    pub last_tunnel_proof: TunnelProof,
}

/// Removes the temporary, credential-containing preflight configuration on
/// every path, including a cancelled future or failed endpoint check.
struct TemporaryConfig(PathBuf);

impl Drop for TemporaryConfig {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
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

async fn stop_failed_tun(
    child: &mut std::process::Child,
    config_path: &std::path::Path,
) -> Result<(), String> {
    // Terminating Xray closes its dynamic WFP session. An abrupt termination
    // may not run the Go cleanup that removes routes and TUN DNS settings,
    // so remove stale routes on the ByMeVPN adapter, never Wi-Fi/Ethernet.
    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_file(config_path);
    crate::tun_health::cleanup_bymevpn_routes_after_exit().await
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

/// Cancellable listener wait: an aborted attempt must not sit through the
/// whole listener timeout before the UI can return to its idle state.
async fn wait_for_probe_listener(port: u16, timeout: Duration) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if connect_cancelled() {
            return false;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return false;
        }
        let slice = remaining.min(Duration::from_millis(60));
        if crate::egress::wait_for_attestation_listener(port, slice).await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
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
    path_ready: bool,
    consecutive_failures: &mut u8,
) -> bool {
    if proof == TunnelProof::RoutingBypass {
        return true;
    }
    if proof.traffic_confirmed() && path_ready {
        *consecutive_failures = 0;
    } else if matches!(
        proof,
        TunnelProof::ProxyUnreachable | TunnelProof::TunUnreachable
    ) || (proof.traffic_confirmed() && !path_ready)
    {
        *consecutive_failures = consecutive_failures.saturating_add(1);
    } else {
        *consecutive_failures = 0;
    }
    *consecutive_failures >= 2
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

#[derive(Default)]
pub struct ReconnectState {
    armed: bool,
    node_code: Option<String>,
    attempt: usize,
    next_attempt: Option<std::time::Instant>,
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

    pub fn due_node(&mut self, enabled: bool, now: std::time::Instant) -> Option<String> {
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
        self.next_attempt = Some(std::time::Instant::now());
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
    matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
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

#[tauri::command]
pub async fn telegram_create_session(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TelegramSessionInit, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let res = request(
        &app,
        Method::POST,
        "/auth/telegram/create-session",
        None,
        false,
        false,
    )
    .await?;
    let token = res
        .get("session_token")
        .and_then(Value::as_str)
        .ok_or("Сервер не вернул токен сессии Telegram.")?;
    let bot_url = res
        .get("bot_url")
        .and_then(Value::as_str)
        .ok_or("Сервер не вернул ссылку на бота.")?;
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    *state.telegram_ticket.lock().map_err(|e| e.to_string())? =
        Some((token.to_string(), generation));
    Ok(TelegramSessionInit {
        session_token: token.to_string(),
        bot_url: bot_url.to_string(),
    })
}

/// Invalidate only the ticket being cancelled: a late IPC call must not
/// revoke a newer Telegram login attempt.
#[tauri::command]
pub fn telegram_cancel_session(
    state: State<'_, AppState>,
    session_token: String,
) -> Result<(), String> {
    let mut ticket = state.telegram_ticket.lock().map_err(|e| e.to_string())?;
    if ticket
        .as_ref()
        .is_some_and(|(token, _)| token == &session_token)
    {
        *ticket = None;
    }
    Ok(())
}

#[tauri::command]
pub async fn telegram_check_session(
    app: AppHandle,
    state: State<'_, AppState>,
    session_token: String,
) -> Result<TelegramCheckResult, String> {
    let token = session_token.trim();
    if token.len() > 256 || token.is_empty() {
        return Err("Некорректный токен Telegram.".into());
    }
    let generation = {
        let current = state.telegram_ticket.lock().map_err(|e| e.to_string())?;
        current
            .as_ref()
            .filter(|(saved, _)| saved == token)
            .map(|(_, generation)| *generation)
            .ok_or("Этот сеанс Telegram уже отменён.")?
    };
    // Never put one-time tickets in a URL, including on server errors.
    // Android uses the same POST-only contract.
    let res = request(
        &app,
        Method::POST,
        "/auth/telegram/check-session",
        Some(json!({"token": token})),
        false,
        false,
    )
    .await?;
    let status = res
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("pending");
    if matches!(status, "authenticated" | "approved" | "success") {
        let access_token = res
            .get("access_token")
            .or_else(|| res.get("access"))
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .ok_or("Telegram не вернул токен доступа.")?;
        let mut user: UserProfile = serde_json::from_value(
            res.get("user")
                .cloned()
                .ok_or("Telegram не вернул профиль пользователя.")?,
        )
        .map_err(|_| "Некорректный профиль Telegram.".to_string())?;
        if user.id.is_null() || user.id.as_str().is_some_and(|id| id.trim().is_empty()) {
            return Err("Telegram не подтвердил ID пользователя.".into());
        }
        if user.name.trim().is_empty() {
            user.name = "Пользователь Telegram".into();
        }
        let subscription: Option<Subscription> = res
            .get("subscription")
            .and_then(|value| serde_json::from_value(normalized_subscription_value(value)).ok());
        let refresh_token = res
            .get("refresh_token")
            .or_else(|| res.get("refresh"))
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("ref_{access_token}"));
        // Check cancellation while the HTTP request was in flight. Keep the
        // ticket lock through credential persistence and avoid fake profiles.
        let _guard = REFRESH_LOCK.lock().await;
        let mut ticket = state.telegram_ticket.lock().map_err(|e| e.to_string())?;
        if !ticket.as_ref().is_some_and(|(saved, ticket_generation)| {
            saved == token && *ticket_generation == generation
        }) {
            return Err("Вход через Telegram отменён.".into());
        }
        require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
        // Telegram may switch the active account. Invalidate any previous
        // identity's invoice before saving the new signed-in credentials.
        AUTH_GENERATION.fetch_add(1, Ordering::SeqCst);
        clear_pending_payment();
        if let Err(err) = save_secret(REFRESH_KEY, &refresh_token)
            .and_then(|_| save_secret(ACCESS_KEY, access_token))
        {
            clear_secrets();
            return Err(err);
        }
        *ticket = None;
        clear_telegram_session();
        return Ok(TelegramCheckResult {
            status: "approved".into(),
            auth: Some(AuthResult { user, subscription }),
        });
    }
    Ok(TelegramCheckResult {
        status: status.to_string(),
        auth: None,
    })
}

#[tauri::command]
pub async fn auth_login(
    app: AppHandle,
    email: String,
    password: String,
) -> Result<AuthResult, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let id = install_id(&app)?;
    let value = request(
        &app,
        Method::POST,
        "/auth/login",
        Some(json!({"email":email.trim(),"password":password,"install_id":id})),
        false,
        false,
    )
    .await?;
    store_auth(value, generation).await
}

#[tauri::command]
pub async fn auth_request_password_reset(app: AppHandle, email: String) -> Result<(), String> {
    let email = email.trim();
    if email.is_empty() || email.len() > 254 || !email.contains('@') {
        return Err("Введите корректный email.".into());
    }
    let value = request(
        &app,
        Method::POST,
        "/auth/password-reset/request",
        Some(json!({"email": email})),
        false,
        false,
    )
    .await?;
    if value.get("status").and_then(Value::as_str) != Some("accepted") {
        return Err("Сервер не подтвердил запрос восстановления пароля.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn auth_register(
    app: AppHandle,
    email: String,
    password: String,
    name: String,
) -> Result<AuthResult, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    if password.chars().count() < 6 {
        return Err("Пароль должен содержать не менее 6 символов.".into());
    }
    let id = install_id(&app)?;
    let value = request(
        &app,
        Method::POST,
        "/auth/register",
        Some(json!({"email":email.trim(),"password":password,"name":name.trim(),"install_id":id})),
        false,
        false,
    )
    .await?;
    store_auth(value, generation).await
}

/// One local shutdown path for manual disconnect, logout and cleanup retries.
/// It only removes routes and DNS settings owned by the ByMeVPN adapter.
async fn stop_tunnel_and_restore_network(state: &AppState) -> Result<(), String> {
    state
        .reconnect
        .lock()
        .map_err(|e| e.to_string())?
        .manually_stopped();

    let active = {
        let mut lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        if let Some(active) = lock.as_mut() {
            let already_exited = active
                .child
                .try_wait()
                .map_err(|e| format!("Не удалось проверить VPN перед отключением: {e}"))?
                .is_some();
            if !already_exited {
                active
                    .child
                    .kill()
                    .map_err(|e| format!("Не удалось остановить VPN: {e}"))?;
                active
                    .child
                    .wait()
                    .map_err(|e| format!("Не удалось дождаться остановки VPN: {e}"))?;
            }
        }
        lock.take()
    };
    if let Some(active) = active {
        let _ = fs::remove_file(active.config_path);
    }
    // A deliberate disconnect returns the machine to normal networking, so the
    // kernel kill switch is released here and not left blocking the user. An
    // unexpected crash cannot reach this line: the filters then stay and the
    // service keeps failing closed.
    crate::protection::on_tunnel_down().await;
    // Disconnect must return in well under a second: killing Xray already
    // drops the tunnel. Route/DNS cleanup (a PowerShell spawn) runs in the
    // background; the recovery flag keeps the next connect retrying it if it
    // fails, so the network is never left half-configured.
    let recovery_required = Arc::clone(&state.network_recovery_required);
    if let Ok(mut required) = recovery_required.lock() {
        *required = true;
    }
    tauri::async_runtime::spawn(async move {
        // A successful cleanup clears the flag. Leaving it set made the next
        // connect repeat the same PowerShell pass over routes that were already
        // gone, which is time the user spends waiting for the spinner.
        if crate::tun_health::cleanup_bymevpn_routes_after_exit()
            .await
            .is_ok()
        {
            if let Ok(mut required) = recovery_required.lock() {
                *required = false;
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub async fn auth_logout(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let _connection_guard = state.connection_gate.lock().await;
    let generation = {
        let _guard = REFRESH_LOCK.lock().await;
        AUTH_GENERATION.load(Ordering::SeqCst)
    };
    // Even when local cleanup fails, revoke the backend session. Keep local
    // credentials until cleanup succeeds so the user can retry the operation.
    let cleanup = stop_tunnel_and_restore_network(&state).await;
    let _ = request_in_session(
        &app,
        Method::DELETE,
        "/vpn/session",
        None,
        true,
        false,
        Some(generation),
    )
    .await;
    cleanup?;
    let _ = request_in_session(
        &app,
        Method::POST,
        "/auth/logout",
        Some(json!({})),
        true,
        false,
        Some(generation),
    )
    .await;
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    clear_secrets();
    *state.telegram_ticket.lock().map_err(|e| e.to_string())? = None;
    Ok(())
}

#[tauri::command]
pub async fn auth_session_generation() -> Result<u64, String> {
    let _guard = REFRESH_LOCK.lock().await;
    read_secret(ACCESS_KEY).ok_or("Сначала войдите в ByMeVPN.")?;
    Ok(AUTH_GENERATION.load(Ordering::SeqCst))
}

#[tauri::command]
pub async fn auth_delete_account(
    app: AppHandle,
    state: State<'_, AppState>,
    generation: u64,
) -> Result<(), String> {
    // Stop and restore this app's tunnel before deleting the account. If the
    // backend refuses deletion, the account remains signed in and can retry.
    let _connection = state.connection_gate.lock().await;
    {
        let _guard = REFRESH_LOCK.lock().await;
        require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    }
    stop_tunnel_and_restore_network(&state).await?;
    let result = request_in_session(
        &app,
        Method::DELETE,
        "/me",
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    if result.get("status").and_then(Value::as_str) != Some("deleted")
        || result.get("access_revoked").and_then(Value::as_bool) != Some(true)
        || result
            .get("recurring_charges_disabled")
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(
            "Удаление не подтверждено сервером. Попробуйте войти снова или обратитесь в поддержку."
                .into(),
        );
    }
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    clear_telegram_session();
    clear_secrets();
    if let Ok(mut reconnect) = state.reconnect.lock() {
        reconnect.manually_stopped();
    }
    Ok(())
}

fn device_is_current(object: &serde_json::Map<String, Value>, install_id: &str) -> bool {
    object
        .get("is_current")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            object
                .get("install_id")
                .and_then(Value::as_str)
                .is_some_and(|id| id == install_id)
        })
}

async fn snapshot(app: &AppHandle) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let me =
        request_in_session(app, Method::GET, "/me", None, true, false, Some(generation)).await?;
    // An outage in the subscription panel must not look like invalid login.
    // Unknown is different from "none" and must not trigger a purchase prompt.
    let sub = request_in_session(
        app,
        Method::GET,
        "/subscription/status",
        None,
        true,
        false,
        Some(generation),
    )
    .await
    .unwrap_or_else(|_| {
        json!({
            "status": "unknown",
            "plan_name": "Не удалось проверить подписку",
            "trial_available": false
        })
    });
    // Device-management downtime must never break login or session recovery.
    let devices = request_in_session(
        app,
        Method::GET,
        "/devices",
        None,
        true,
        false,
        Some(generation),
    )
    .await
    .ok();
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    let user = me.get("user").unwrap_or(&me).clone();
    let subscription = normalized_subscription_value(sub.get("subscription").unwrap_or(&sub));
    let current_install_id = install_id(app)?;
    let mut device_list = devices
        .as_ref()
        .and_then(|response| response.get("devices"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for device in &mut device_list {
        if let Some(object) = device.as_object_mut() {
            // 3x-ui identifies the current device through X-HWID on the
            // backend. Preserve its canonical boolean, not a fabricated
            // comparison with an install_id that the API never returns.
            let current = device_is_current(object, &current_install_id);
            object.insert("is_current".into(), json!(current));
        }
    }
    Ok(
        json!({"user":user,"subscription":subscription,"devices":device_list,
        "devices_supported": devices.is_some()}),
    )
}

#[tauri::command]
pub async fn restore_session(app: AppHandle) -> Result<Option<AuthResult>, String> {
    {
        let _guard = REFRESH_LOCK.lock().await;
        if read_secret(ACCESS_KEY).is_none() {
            // Legacy URL import never issued API credentials. Do not restore it as a
            // misleading authenticated user with a fictitious active subscription.
            clear_telegram_session();
            if read_secret(REFRESH_KEY).is_none() {
                return Ok(None);
            }
            match refresh(&http(&app)?).await {
                Ok(()) => {}
                Err(RefreshError::InvalidSession) => {
                    clear_secrets();
                    return Ok(None);
                }
                Err(RefreshError::Unavailable(message)) => return Err(message),
            }
        }
    }
    let data = snapshot(&app).await?;
    let user: UserProfile = serde_json::from_value(data["user"].clone())
        .map_err(|e| format!("Некорректный профиль: {e}"))?;
    let subscription =
        serde_json::from_value(normalized_subscription_value(&data["subscription"])).ok();
    Ok(Some(AuthResult { user, subscription }))
}

#[tauri::command]
pub async fn account_snapshot(app: AppHandle) -> Result<Value, String> {
    snapshot(&app).await
}

fn server_array(data: &Value) -> Option<&Vec<Value>> {
    data.as_array()
        .or_else(|| data.get("servers").and_then(Value::as_array))
        .or_else(|| {
            data.get("data")
                .and_then(|nested| nested.get("servers"))?
                .as_array()
        })
        .or_else(|| data.get("raw_array").and_then(Value::as_array))
}

/// Round-trip time to the server's own endpoint over a single TCP handshake:
/// no Xray process, no TUN, no payload. The catalogue shows this while the
/// HTTPS-through-VPN probe has to stay off.
///
/// The name is resolved before the clock starts and every returned address is
/// raced, so the number is the handshake and nothing else. Resolving inside the
/// measurement charged DNS to the server and reported hundreds of milliseconds
/// for endpoints that answer in tens; trying the addresses one by one made a
/// dual-stack host whose first record is unreachable burn the whole budget.
async fn measure_tcp_rtt(host: &str, port: u16, budget: Duration) -> Option<u32> {
    let deadline = tokio::time::Instant::now() + budget;
    let resolve_budget = deadline.saturating_duration_since(tokio::time::Instant::now());
    let lookup = tokio::time::timeout(resolve_budget, tokio::net::lookup_host((host, port)))
        .await
        .ok()?
        .ok()?;
    let addrs: Vec<std::net::SocketAddr> = lookup.collect();
    if addrs.is_empty() {
        return None;
    }
    let mut tasks = tokio::task::JoinSet::new();
    for addr in addrs {
        tasks.spawn(async move {
            let started = std::time::Instant::now();
            if tokio::net::TcpStream::connect(addr).await.is_err() {
                return None;
            }
            let elapsed = started.elapsed().as_millis();
            Some(u32::try_from(elapsed).unwrap_or(u32::MAX).max(1))
        });
    }
    let mut best: Option<u32> = None;
    let collect = async {
        while let Some(joined) = tasks.join_next().await {
            if let Ok(Some(rtt)) = joined {
                best = Some(best.map_or(rtt, |current: u32| current.min(rtt)));
            }
        }
    };
    let collect_budget = deadline.saturating_duration_since(tokio::time::Instant::now());
    let _ = tokio::time::timeout(collect_budget, collect).await;
    best
}

fn server_ping_cache_key(node_code: &str, config: &Value) -> String {
    let serialized = serde_json::to_vec(config).unwrap_or_default();
    let mut digest = Sha256::new();
    digest.update(node_code.as_bytes());
    digest.update([0]);
    digest.update(serialized);
    format!("{:x}", digest.finalize())
}

#[tauri::command]
pub async fn get_servers(
    app: AppHandle,
    state: State<'_, AppState>,
    force_probe: Option<bool>,
) -> Result<Vec<Value>, String> {
    let data = request(&app, Method::GET, "/servers", None, true, false).await?;
    let servers = server_array(&data).ok_or("Сервер не вернул список доступных локаций.")?;
    // Catalog refreshes must not add probe traffic while a connect/disconnect
    // operation is in progress. A measured tunnel is not a reason to skip the
    // probe: the handshake below travels the same route the client will use, so
    // the list keeps answering "how far is this server" while the VPN is up.
    let should_probe = state.connection_gate.try_lock().is_ok();
    // While a tunnel is up, connect() is answered by Xray's own TCP stack, so a
    // handshake to any endpoint completes in about a millisecond and says
    // nothing about distance. Skip the probe and show the round trip that was
    // measured before the tunnel was installed.
    let active_tunnel = state.tunnel.lock().ok().and_then(|lock| {
        lock.as_ref().map(|active| {
            (
                active._node_code.clone(),
                active.cached_ping_ms,
                active.probe_port,
                active.probe_password.clone(),
            )
        })
    });
    // A user asking for a measurement gets a longer budget per server than the
    // silent refresh behind the catalogue, which must never delay the list.
    let rtt_budget = if force_probe.unwrap_or(false) {
        Duration::from_millis(1400)
    } else {
        Duration::from_millis(900)
    };
    let mut rtt_targets = Vec::new();
    let mut normalized = Vec::with_capacity(servers.len());
    for server in servers {
        let config = server.get("config").unwrap_or(server);
        let code = server
            .get("node_code")
            .or_else(|| server.get("code"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if code.is_empty() {
            continue;
        }
        let code_upper = server
            .get("country_code")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        let country_fallback = match code_upper.as_str() {
            "DE" => "Германия",
            "NL" => "Нидерланды",
            "US" => "США",
            "FI" => "Финляндия",
            "SE" => "Швеция",
            "GB" => "Великобритания",
            _ => "Основной сервер",
        };
        let country_en_fallback = match code_upper.as_str() {
            "DE" => "Germany",
            "NL" => "Netherlands",
            "US" => "USA",
            "FI" => "Finland",
            "SE" => "Sweden",
            "GB" => "United Kingdom",
            _ => "Main Server",
        };
        let country = server
            .get("country")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty() && *v != "Unknown")
            .unwrap_or(country_fallback);
        let country_en = server
            .get("country_en")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(if country == country_fallback {
                country_en_fallback
            } else {
                country
            });
        let city = server
            .get("city")
            .and_then(Value::as_str)
            .filter(|v| *v != "Unknown")
            .unwrap_or("");
        let city_en = server
            .get("city_en")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(city);
        let name = server
            .get("display_name")
            .or_else(|| server.get("name"))
            .or_else(|| server.get("remark"))
            .and_then(Value::as_str)
            .unwrap_or(code);
        let name_en = server
            .get("display_name_en")
            .or_else(|| server.get("name_en"))
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(country_en);
        let protocol = config
            .get("protocol")
            .and_then(Value::as_str)
            .unwrap_or("vless");
        let security = config.get("security").and_then(Value::as_str).unwrap_or("");
        // Mirror the tunnel builder's default so the transport chip is always
        // truthful even when the API config omits `network`.
        let is_hysteria_protocol =
            protocol.eq_ignore_ascii_case("hysteria2") || protocol.eq_ignore_ascii_case("hy2");
        let network = config
            .get("network")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .unwrap_or(if is_hysteria_protocol { "udp" } else { "tcp" });
        // Use the normalized ISO-3166 alpha-2 code so newly added server
        // countries get a flag without requiring a Windows-client release.
        let flag_fallback = country_flag(&code_upper);
        let flag = server
            .get("flag")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .unwrap_or(&flag_fallback);
        let host = config
            .get("server")
            .or_else(|| config.get("endpoint"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let port = config.get("port").and_then(Value::as_u64).unwrap_or(443);
        let supported = supports_windows_session(config);
        let valid_endpoint = !host.is_empty() && (1..=65535).contains(&port);
        // Report the network round trip to the server itself. The old
        // HTTPS-through-Xray probe started a temporary core for every row, so
        // the list stayed in "queued" for minutes and the value it produced
        // included Xray and TLS work instead of the network latency.
        if supported && valid_endpoint && active_tunnel.is_none() {
            rtt_targets.push((code.to_string(), host.clone(), port as u16));
        }
        normalized.push(json!({"code":code, "name":name, "name_en":name_en,
            "country":country, "country_en":country_en, "country_code":code_upper,
            "city":city, "city_en":city_en,
            "protocol":protocol, "security":security, "network":network,
            "ping_method": "tcp_rtt",
            "flag":flag, "supported":supported,
            "ping":0, "rtt_ms":0}));
    }
    // One TCP handshake per endpoint answers the question the list asks —
    // which server is near — without a process or a payload. The values are
    // joined back into the catalogue itself: background latency events used to
    // arrive after the rows were painted, so every server read "not tested".
    let mut latencies: HashMap<String, u32> = HashMap::new();
    if should_probe && !rtt_targets.is_empty() {
        // One slot per row: a fixed cap of 12 left every server past the
        // twelfth queued behind the timeout, so its row showed no value at all.
        let slots = std::sync::Arc::new(tokio::sync::Semaphore::new(rtt_targets.len().min(32)));
        let mut tasks = tokio::task::JoinSet::new();
        for (code, host, port) in rtt_targets {
            let slots = slots.clone();
            tasks.spawn(async move {
                let Ok(_permit) = slots.acquire_owned().await else {
                    return None;
                };
                measure_tcp_rtt(&host, port, rtt_budget)
                    .await
                    .map(|rtt| (code, rtt))
            });
        }
        let collect = async {
            while let Some(joined) = tasks.join_next().await {
                if let Ok(Some((code, rtt))) = joined {
                    latencies.insert(code, rtt);
                }
            }
        };
        // A filtered or rate-limited network must never hold the catalogue
        // open; unanswered rows simply stay unmeasured.
        let _ = tokio::time::timeout(Duration::from_millis(1000), collect).await;
    }
    for server in normalized.iter_mut() {
        let code = server
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        if let Some(rtt) = latencies.get(&code).copied() {
            server["ping"] = json!(rtt);
            server["rtt_ms"] = json!(rtt);
        }
    }
    // The server in use keeps the value measured while Windows still routed
    // normally, instead of a tunnel-local millisecond.
    if let Some((node_code, cached_ping, port, password)) = active_tunnel {
        if cached_ping > 0 {
            for server in normalized.iter_mut() {
                if server.get("code").and_then(Value::as_str) == Some(node_code.as_str()) {
                    server["ping"] = json!(cached_ping);
                    server["rtt_ms"] = json!(cached_ping);
                }
            }
        }
        // An explicit "check latency" tap while connected goes through the
        // tunnel's own inbound, because a direct handshake would only time the
        // local stack. It includes TLS, so it is reported as such.
        if should_probe && force_probe.unwrap_or(false) {
            if let Ok(Some(latency)) = tokio::time::timeout(
                Duration::from_millis(1800),
                crate::egress::measure_xray_server_latency(port, &password),
            )
            .await
            {
                for server in normalized.iter_mut() {
                    if server.get("code").and_then(Value::as_str) == Some(node_code.as_str()) {
                        server["ping"] = json!(latency);
                        server["rtt_ms"] = json!(latency);
                        server["ping_method"] = json!("vpn_https");
                    }
                }
            }
        }
    }
    Ok(normalized)
}

/// Android V2 sells exact, device-scoped plans (1m_d2, 3m_d5, etc.).
/// Never infer prices/durations from legacy flat catalogs or other tiers.
fn mobile_plan_duration(code: &str, devices: i64) -> Option<i64> {
    for (base, days) in [("1m", 30), ("3m", 120), ("6m", 240), ("12m", 450)] {
        if code == format!("{base}_d{devices}") {
            return Some(days);
        }
    }
    None
}

fn country_flag(code: &str) -> String {
    let code = if code == "UK" { "GB" } else { code };
    let mut chars = code.chars();
    let (Some(first), Some(second), None) = (chars.next(), chars.next(), chars.next()) else {
        return "🌐".to_string();
    };
    if !first.is_ascii_uppercase() || !second.is_ascii_uppercase() {
        return "🌐".to_string();
    }
    char::from_u32(0x1F1E6 + u32::from(first as u8 - b'A'))
        .unwrap()
        .to_string()
        + &char::from_u32(0x1F1E6 + u32::from(second as u8 - b'A'))
            .unwrap()
            .to_string()
}

fn confirmed_mobile_plan(plan: &Value, devices: i64, checkout_default: bool) -> Option<Value> {
    let code = plan.get("code")?.as_str()?;
    let expected_days = mobile_plan_duration(code, devices)?;
    let days = plan.get("days")?.as_i64()?;
    let price = plan.get("price_rub")?.as_i64()?;
    let tier = plan.get("devices").and_then(Value::as_i64).unwrap_or(2);
    if days != expected_days || price <= 0 || tier != devices {
        return None;
    }
    let mut verified = plan.clone();
    verified["purchase_enabled"] = json!(plan
        .get("purchase_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(checkout_default));
    verified["devices"] = json!(devices);
    Some(verified)
}

fn mobile_catalog_plans(catalog: &Value, devices: i64) -> Vec<Value> {
    let checkout_default = catalog
        .get("payment_enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let plans = catalog
        .get("raw_array")
        .or_else(|| catalog.get("plans"))
        .and_then(Value::as_array);
    // Some backends preserve the catalog as a JSON-encoded string.
    let raw = catalog
        .get("raw")
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str::<Vec<Value>>(raw).ok());
    plans
        .cloned()
        .or(raw)
        .unwrap_or_default()
        .iter()
        .filter_map(|plan| confirmed_mobile_plan(plan, devices, checkout_default))
        .collect()
}

#[tauri::command]
pub async fn get_plans(app: AppHandle) -> Result<Vec<Value>, String> {
    // Android V2 explicitly scopes pricing to each device tier, and requires auth.
    // Each tier is independent: one unavailable tier should not hide valid offers.
    let tasks: Vec<_> = [2_i64, 5, 10]
        .into_iter()
        .map(|devices| {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let path = format!("/mobile/v2/plans?devices={devices}");
                (
                    devices,
                    request(&app, Method::GET, &path, None, true, false).await,
                )
            })
        })
        .collect();
    let mut confirmed = Vec::new();
    let mut failure = None;
    for task in tasks {
        match task.await {
            Ok((devices, Ok(body))) => confirmed.extend(mobile_catalog_plans(&body, devices)),
            Ok((_, Err(error))) => failure = Some(error),
            Err(error) => failure = Some(format!("Не удалось загрузить тарифы: {error}")),
        }
    }
    if confirmed.is_empty() {
        return Err(failure.unwrap_or_else(|| {
            "Сервер не вернул ни одного подтверждённого тарифа Android V2.".into()
        }));
    }
    Ok(confirmed)
}

#[tauri::command]
pub async fn delete_device(
    app: AppHandle,
    device_id: String,
    generation: u64,
) -> Result<(), String> {
    if device_id.is_empty()
        || device_id.len() > 80
        || !device_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Некорректный идентификатор устройства.".into());
    }
    request_in_session(
        &app,
        Method::DELETE,
        &format!("/devices/{device_id}"),
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    Ok(())
}

// Keep the legacy IPC entry point strict: Android's backend requires a
// server-issued nonce tied to the signed ID token. Never accept email/name
// fields from the untrusted WebView as Google account identity.
#[tauri::command]
pub async fn auth_google(
    app: AppHandle,
    id_token: String,
    nonce: String,
) -> Result<AuthResult, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    if id_token.len() > 16_384
        || id_token.split('.').count() != 3
        || nonce.len() < 24
        || nonce.len() > 256
    {
        return Err("Некорректный токен или одноразовый запрос входа Google.".into());
    }
    let id = install_id(&app)?;
    let result = request(
        &app,
        Method::POST,
        "/auth/google",
        Some(json!({"id_token": id_token, "nonce": nonce, "install_id": id})),
        false,
        false,
    )
    .await?;
    store_auth(result, generation).await
}

/// Windows Desktop OAuth: server nonce + native system browser with PKCE.
/// All Google tokens stay inside Rust; only the verified ByMeVPN user snapshot
/// is returned to the WebView.
#[tauri::command]
pub async fn auth_google_desktop(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<AuthResult, String> {
    let _login_guard = state.google_gate.lock().await;
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let config = request(
        &app,
        Method::GET,
        "/auth/google/desktop-client",
        None,
        false,
        false,
    )
    .await?;
    let client_id = config
        .get("client_id")
        .and_then(Value::as_str)
        .ok_or("Сервер не настроил Google OAuth Desktop Client ID.")?;
    let challenge = request(
        &app,
        Method::POST,
        "/auth/google/nonce",
        Some(json!({})),
        false,
        false,
    )
    .await?;
    let nonce = challenge
        .get("nonce")
        .and_then(Value::as_str)
        .ok_or("Сервер не выдал одноразовый код Google.")?;
    let id = install_id(&app)?;
    // When configured, let the backend perform the Google token exchange
    // with the Desktop client credential in server-only environment storage.
    // The authorization code and PKCE verifier never pass into the WebView.
    if config.get("server_code_exchange").and_then(Value::as_bool) == Some(true) {
        let code = crate::google_desktop::acquire_code(client_id, nonce).await?;
        let result = request(
            &app,
            Method::POST,
            "/auth/google/desktop-exchange",
            Some(json!({
                "code": code.code,
                "code_verifier": code.code_verifier,
                "redirect_uri": code.redirect_uri,
                "nonce": nonce,
                "install_id": id,
            })),
            false,
            false,
        )
        .await?;
        store_auth(result, generation).await
    } else {
        // Existing deployments that have not configured server exchange
        // retain the original PKCE flow and clear provider error codes.
        let token = crate::google_desktop::acquire_id_token(client_id, nonce).await?;
        let result = request(
            &app,
            Method::POST,
            "/auth/google",
            Some(json!({"id_token": token, "nonce": nonce, "install_id": id})),
            false,
            false,
        )
        .await?;
        store_auth(result, generation).await
    }
}

#[tauri::command]
pub async fn activate_trial(app: AppHandle) -> Result<Subscription, String> {
    let id = install_id(&app)?;
    let res = request(
        &app,
        Method::POST,
        "/subscription/trial",
        Some(json!({
            "install_id": id,
            "device_model": "Windows PC"
        })),
        true,
        false,
    )
    .await?;
    let sub = res.get("subscription").unwrap_or(&res);
    serde_json::from_value(normalized_subscription_value(sub))
        .map_err(|e| format!("Некорректный статус: {e}"))
}

#[tauri::command]
pub async fn get_auto_renewal(app: AppHandle) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let value = request_in_session(
        &app,
        Method::GET,
        "/mobile/v2/renewal",
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    let enabled = renewal_status(&value)?;
    let can_enable = renewal_can_enable(&value)?;
    Ok(json!({"enabled": enabled, "can_enable": can_enable, "generation": generation}))
}

#[tauri::command]
pub async fn enable_auto_renewal(app: AppHandle, generation: u64) -> Result<(), String> {
    let value = request_in_session(
        &app,
        Method::POST,
        "/mobile/v2/renewal/enable",
        Some(json!({"confirm": true})),
        true,
        false,
        Some(generation),
    )
    .await?;
    confirm_renewal_activation(&value)
}

#[tauri::command]
pub async fn cancel_auto_renewal(app: AppHandle, generation: u64) -> Result<(), String> {
    let value = request_in_session(
        &app,
        Method::POST,
        "/mobile/v2/renewal/cancel",
        Some(json!({"confirm": true})),
        true,
        false,
        Some(generation),
    )
    .await?;
    confirm_renewal_cancellation(&value)
}

fn renewal_status(value: &Value) -> Result<bool, String> {
    value
        .get("auto_renew")
        .and_then(Value::as_bool)
        .ok_or_else(|| "Сервер не подтвердил статус автопродления.".into())
}

fn renewal_can_enable(value: &Value) -> Result<bool, String> {
    value
        .get("can_enable")
        .and_then(Value::as_bool)
        .ok_or_else(|| "Сервер не подтвердил возможность включения автопродления.".into())
}

fn confirm_renewal_activation(value: &Value) -> Result<(), String> {
    if value.get("enabled").and_then(Value::as_bool) != Some(true)
        || value.get("auto_renew").and_then(Value::as_bool) != Some(true)
    {
        return Err("Сервер не подтвердил включение автопродления. Обновите статус.".into());
    }
    Ok(())
}

fn confirm_renewal_cancellation(value: &Value) -> Result<(), String> {
    if value.get("cancelled").and_then(Value::as_bool) != Some(true)
        || value.get("auto_renew").and_then(Value::as_bool) != Some(false)
        || value.get("paid_access_preserved").and_then(Value::as_bool) != Some(true)
    {
        return Err("Сервер не подтвердил отключение автопродления. Обновите статус.".into());
    }
    Ok(())
}

#[tauri::command]
pub async fn create_payment(
    app: AppHandle,
    plan_code: String,
    devices: Option<i64>,
    amount_rub: Option<i64>,
    days: Option<i64>,
    request_id: Option<String>,
) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    let dev = devices.unwrap_or(2);
    if !matches!(dev, 2 | 5 | 10) {
        return Err("Недопустимое количество устройств.".into());
    }
    let canonical_days = mobile_plan_duration(&plan_code, dev)
        .ok_or("Неизвестный тариф Android V2 для выбранного числа устройств.")?;
    let submitted_days = days
        .filter(|days| *days > 0)
        .ok_or("Не загружен срок тарифа.")?;
    let submitted_price = amount_rub
        .filter(|price| *price > 0)
        .ok_or("Не загружена цена тарифа.")?;
    if submitted_days != canonical_days {
        return Err("Срок тарифа не соответствует проверенному каталогу.".into());
    }
    let request_id = request_id.unwrap_or_else(|| format!("req_{}", Uuid::new_v4().simple()));
    if request_id.len() < 8
        || request_id.len() > 128
        || !request_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Некорректный идентификатор платежа.".into());
    }

    // Revalidate server-owned price, duration, tier and checkout capability.
    // A stale or tampered desktop UI must never initiate an unknown payment.
    let catalog = request_in_session(
        &app,
        Method::GET,
        &format!("/mobile/v2/plans?devices={dev}"),
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    let matching = mobile_catalog_plans(&catalog, dev)
        .into_iter()
        .find(|p| p.get("code").and_then(Value::as_str) == Some(plan_code.as_str()));
    let plan = matching.ok_or("Выбранный тариф больше не доступен. Обновите список тарифов.")?;
    if plan.get("price_rub").and_then(Value::as_i64) != Some(submitted_price)
        || plan.get("days").and_then(Value::as_i64) != Some(submitted_days)
    {
        return Err("Цена или срок тарифа изменились. Обновите тарифы перед оплатой.".into());
    }
    if plan.get("purchase_enabled").and_then(Value::as_bool) != Some(true) {
        return Err("Сервер временно отключил оплату этого тарифа.".into());
    }

    // New Android contract: send ONLY the canonical SKU and an idempotency
    // key; the backend, not the desktop client, owns the checkout terms.
    let result = request_in_session(
        &app,
        Method::POST,
        "/mobile/v2/payment/create",
        Some(json!({
            "plan_code": plan_code,
            "provider": "yookassa",
            "request_id": request_id
        })),
        true,
        false,
        Some(generation),
    )
    .await?;
    let invoice = result
        .get("invoice_id")
        .and_then(Value::as_str)
        .ok_or("Сервер оплаты не вернул идентификатор счёта.")?;
    if invoice.is_empty()
        || invoice.len() > 128
        || !invoice
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Сервер оплаты вернул некорректный номер счёта.".into());
    }
    let payment_url = result
        .get("payment_url")
        .or_else(|| result.get("confirmation_url"))
        .and_then(Value::as_str)
        .ok_or("Сервер не вернул ссылку на оплату.")?;
    if !payment_url_is_allowed(payment_url) {
        return Err("Ссылка оплаты не принадлежит проверенному провайдеру.".into());
    }
    if result
        .get("provider")
        .and_then(Value::as_str)
        .is_some_and(|provider| provider != "yookassa")
    {
        return Err("Сервер вернул неожиданного платёжного провайдера.".into());
    }
    let pending = json!({
        "plan_code":plan_code, "devices":dev, "price_rub":submitted_price,
        "days":submitted_days, "invoice_id":invoice, "payment_url":payment_url,
        "request_id":request_id
    });
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    save_secret(PENDING_PAYMENT_KEY, &pending.to_string())?;
    Ok(result)
}

fn payment_url_is_allowed(url: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or_default();
    parsed.scheme() == "https"
        && (host == "yookassa.ru"
            || host.ends_with(".yookassa.ru")
            || host == "yoomoney.ru"
            || host.ends_with(".yoomoney.ru"))
        && parsed.port().is_none_or(|port| port == 443)
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

/// Query invoice-specific fulfillment; an active prior subscription does not
/// prove that this invoice was paid.
#[tauri::command]
pub async fn check_payment(app: AppHandle, invoice_id: String) -> Result<Value, String> {
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    if invoice_id.is_empty()
        || invoice_id.len() > 128
        || !invoice_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err("Некорректный номер счёта.".into());
    }
    let result = request_in_session(
        &app,
        Method::GET,
        &format!("/mobile/v2/payment/check?invoice_id={invoice_id}&provider=yookassa"),
        None,
        true,
        false,
        Some(generation),
    )
    .await?;
    let paid = matches!(
        result.get("status").and_then(Value::as_str),
        Some("succeeded" | "paid" | "completed")
    ) && result.get("is_active").and_then(Value::as_bool) == Some(true);
    let failed = matches!(
        result.get("status").and_then(Value::as_str),
        Some("failed" | "canceled" | "cancelled" | "expired")
    );
    let _guard = REFRESH_LOCK.lock().await;
    require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst))?;
    if (paid || failed)
        && get_pending_payment()
            .as_ref()
            .and_then(|p| p.get("invoice_id"))
            .and_then(Value::as_str)
            == Some(invoice_id.as_str())
    {
        clear_pending_payment();
    }
    Ok(result)
}

// The packaged path must match bundle.resources in tauri.conf.json.
// Old installers used an array with "../"; Tauri rewrites it to "_up_".
fn bundled_runtime_candidates(resource_root: &std::path::Path) -> [PathBuf; 2] {
    [
        resource_root.join("vendor/runtime/windows-x64"),
        resource_root.join("_up_/vendor/runtime/windows-x64"),
    ]
}

fn find_verified_runtime(candidates: impl IntoIterator<Item = PathBuf>) -> Result<PathBuf, String> {
    let mut damaged_or_incomplete = false;
    for directory in candidates {
        if !directory.join("xray.exe").is_file() && !directory.join("wintun.dll").is_file() {
            continue;
        }
        if verify_runtime(&directory).is_ok() {
            return Ok(directory);
        }
        damaged_or_incomplete = true;
    }
    if damaged_or_incomplete {
        Err("Компоненты VPN повреждены или неполные. Переустановите ByMeVPN из полного установщика (.exe).".into())
    } else {
        Err("Не найдены компоненты Xray и Wintun. Установите ByMeVPN через полный установщик .exe, а не запускайте отдельный файл bymevpn.exe.".into())
    }
}

pub fn get_runtime_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let mut candidates = Vec::new();
    // Prefer the installer's resource directory. Never search an arbitrary
    // working directory ahead of bundled, hash-verified executables.
    if let Ok(resources) = app.path().resource_dir() {
        candidates.extend(bundled_runtime_candidates(&resources));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.extend(bundled_runtime_candidates(parent));
            // Preserve support for the fully extracted portable ZIP.
            candidates.push(parent.join("runtime/windows-x64"));
        }
    }
    // Developer cargo run from the repository root.
    if cfg!(debug_assertions) {
        candidates.push(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/runtime/windows-x64"),
        );
    }
    find_verified_runtime(candidates)
}

fn default_settings() -> Value {
    json!({
        "autoStart": false,
        "autoConnect": false,
        "autoReconnect": true,
        "stayConnectedInBackground": true,
        "bypassRu": true,
        "splitTunneling": false,
        "splitTunnelingApps": [],
        "adBlock": "none",
        "dnsMode": "cloudflare",
        "killSwitch": false,
        "language": "system",
        "backgroundUpdates": true,
        "selectedServerCode": "auto"
    })
}

fn validate_setting(key: &str, value: &Value) -> Result<(), String> {
    match key {
        "autoStart" | "autoConnect" | "autoReconnect" | "backgroundUpdates" | "bypassRu"
        | "splitTunneling" => {
            if !value.is_boolean() {
                return Err("Эта настройка должна иметь значение вкл./выкл.".into());
            }
        }
        "splitTunnelingApps" => {
            let apps = value
                .as_array()
                .ok_or("Список исключённых приложений имеет неверный формат.")?;
            if apps.len() > 256 {
                return Err("Слишком много исключённых приложений.".into());
            }
            for app in apps {
                let path = app
                    .as_str()
                    .ok_or("Некорректный путь приложения в списке исключений.")?;
                if path.len() < 4
                    || path.len() > 260
                    || path.chars().any(|c| c.is_control())
                    || !path.to_ascii_lowercase().ends_with(".exe")
                {
                    return Err("Некорректный путь приложения в списке исключений.".into());
                }
            }
        }
        "stayConnectedInBackground" => {
            if !value.is_boolean() {
                return Err("Эта настройка должна иметь значение вкл./выкл.".into());
            }
        }
        "killSwitch" => {
            if value != &Value::Bool(false) {
                return Err("Функция будет доступна после проверки безопасности Windows.".into());
            }
        }
        "adBlock" => {
            if !matches!(value.as_str(), Some("none" | "basic" | "recommended")) {
                return Err("Неизвестный режим блокировки рекламы.".into());
            }
        }
        "dnsMode" => {
            if !matches!(value.as_str(), Some("cloudflare" | "adguard" | "google")) {
                return Err("Неизвестный DNS-провайдер.".into());
            }
        }
        "language" => {
            if !matches!(value.as_str(), Some("ru" | "en" | "system")) {
                return Err("Приложение поддерживает RU, EN и язык системы.".into());
            }
        }
        "selectedServerCode" => {
            let code = value.as_str().ok_or("Некорректный код сервера.")?;
            if code.is_empty()
                || code.len() > 128
                || !code
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            {
                return Err("Некорректный код сервера.".into());
            }
        }
        _ => return Err("Неизвестная настройка.".into()),
    }
    Ok(())
}

pub fn load_settings(app: &AppHandle) -> Value {
    let mut settings = default_settings();
    let dir = match app.path().app_data_dir() {
        Ok(dir) => dir,
        Err(_) => return settings,
    };
    let path = dir.join("settings.json");
    if let Ok(saved) = fs::read(&path) {
        if let Ok(Value::Object(saved)) = serde_json::from_slice::<Value>(&saved) {
            for (key, val) in saved {
                // Ignore stale, invalid and unsupported settings during migration.
                if validate_setting(&key, &val).is_ok() {
                    settings[&key] = val;
                }
            }
        }
    }
    settings
}

#[tauri::command]
pub fn get_settings(app: AppHandle) -> Value {
    load_settings(&app)
}

#[tauri::command]
pub async fn save_setting(app: AppHandle, key: String, value: Value) -> Result<(), String> {
    validate_setting(&key, &value)?;
    let _guard = SETTINGS_LOCK.lock().await;
    let dir: PathBuf = app.path().app_data_dir().map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("settings.json");
    let tmp = dir.join(format!("settings.{}.tmp", Uuid::new_v4()));
    let mut settings = load_settings(&app);
    settings[&key] = value;
    let serialized = serde_json::to_vec_pretty(&settings).map_err(|e| e.to_string())?;
    fs::write(&tmp, serialized).map_err(|e| e.to_string())?;
    if let Err(error) = fs::rename(&tmp, &path) {
        let _ = fs::remove_file(tmp);
        return Err(format!("Не удалось сохранить настройки: {error}"));
    }
    Ok(())
}

/// Catalog for the split-tunneling picker. Reading the registry and the
/// program folders is blocking work, so it never runs on the UI thread.
#[tauri::command]
pub async fn list_installed_apps() -> Vec<crate::installed_apps::InstalledApp> {
    tauri::async_runtime::spawn_blocking(crate::installed_apps::collect_installed_apps)
        .await
        .unwrap_or_default()
}

#[tauri::command]
pub async fn vpn_start(
    app: AppHandle,
    state: State<'_, AppState>,
    node_code: Option<String>,
) -> Result<TunnelMetrics, String> {
    match vpn_start_inner(app.clone(), &state, node_code.clone(), false).await {
        Ok(metrics) => Ok(metrics),
        // A first attempt that could not confirm traffic is usually a handshake
        // that landed while Windows was still settling, not a dead country:
        // customers made it work by pressing "Повторить". Do that once here.
        Err(error) if is_transient_start_failure(&error) => {
            tokio::time::sleep(Duration::from_millis(50)).await;
            vpn_start_inner(app, &state, node_code, false).await
        }
        Err(error) => Err(error),
    }
}

/// Failures worth one automatic second attempt: the tunnel was started and
/// rolled back cleanly, so nothing is left to repair.
fn is_transient_start_failure(error: &str) -> bool {
    error.starts_with("Сервер отвечает, но интернет через него не идёт")
        || error.starts_with("VPN остановился сразу после запуска")
        || error.starts_with("Xray не открыл локальный порт проверки")
        || error.starts_with("Windows не применила маршруты VPN")
}

/// Selects the server with the smallest positive outbound latency. Used by
/// automatic mode so the fastest measured server is chosen instead of a
/// TCP-only catalog probe.
pub fn select_fastest_server_latency<S: AsRef<str>>(candidates: &[(S, u32)]) -> Option<String> {
    candidates
        .iter()
        .filter(|(_, ping)| *ping > 0)
        .min_by_key(|(_, ping)| *ping)
        .map(|(code, _)| code.as_ref().to_string())
}

async fn vpn_start_inner(
    app: AppHandle,
    state: &AppState,
    node_code: Option<String>,
    automatic: bool,
) -> Result<TunnelMetrics, String> {
    let _connection_guard = state.connection_gate.lock().await;
    // This attempt owns the cancel flag only after it owns the gate, so a tap
    // that cancels while the attempt is still queued is never lost.
    CANCEL_CONNECT.store(false, Ordering::SeqCst);
    // Stale ByMeVPN routes are cleaned at startup and whenever a failed
    // disconnect raised `network_recovery_required` (checked below); an extra
    // PowerShell pass here delayed every connect by a full process start.
    cancellation_requested()?;
    if automatic {
        let enabled = load_settings(&app)
            .get("autoReconnect")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let reconnect = state.reconnect.lock().map_err(|e| e.to_string())?;
        if !reconnect.permits_retry(enabled, &node_code) {
            return Err("Автоматическое восстановление отменено.".into());
        }
    }
    let generation = AUTH_GENERATION.load(Ordering::SeqCst);
    {
        let lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        if lock.is_some() {
            return Err("Подключение уже активно.".into());
        }
    }
    let recovery_required = state
        .network_recovery_required
        .lock()
        .map(|required| *required)
        .unwrap_or(true);
    if recovery_required {
        crate::tun_health::cleanup_bymevpn_routes_after_exit()
            .await
            .map_err(|error| format!("Сначала восстановите сеть Windows: {error}"))?;
        if let Ok(mut required) = state.network_recovery_required.lock() {
            *required = false;
        }
    }

    cancellation_requested()?;
    // Check that user has an active or trial subscription before launching tunnel
    let sub_status = tokio::select! {
        result = request_in_session(
            &app,
            Method::GET,
            "/subscription/status",
            None,
            true,
            false,
            Some(generation),
        ) => result,
        _ = wait_for_connect_cancel() => return Err(CONNECTION_CANCELLED.into()),
    }
    .map_err(|e| format!("Не удалось проверить подписку. Подключение не начато: {e}"))?;
    let subscription = sub_status.get("subscription").unwrap_or(&sub_status);
    let status = subscription
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    if status == "unknown" {
        return Err(
            "Статус подписки пока неизвестен. Повторите проверку при доступной сети.".into(),
        );
    }
    if !matches!(status, "active" | "trial" | "grace") {
        return Err("Для подключения требуется активная подписка ByMeVPN. Активируйте пробный доступ или выберите тариф.".into());
    }

    let runtime_dir = get_runtime_dir(&app)?;

    let settings = load_settings(&app);
    let bypass_ru = settings
        .get("bypassRu")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let ad_block = settings
        .get("adBlock")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let dns_mode = settings
        .get("dnsMode")
        .and_then(Value::as_str)
        .unwrap_or("cloudflare");
    // Split tunneling is a Windows feature: excluded applications keep using
    // the physical adapter while every other process stays in the tunnel.
    let split_apps: Vec<String> = if settings
        .get("splitTunneling")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        settings
            .get("splitTunnelingApps")
            .and_then(Value::as_array)
            .map(|apps| {
                apps.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let chosen_node = node_code.unwrap_or_else(|| "auto".to_string());
    let reconnect_node = chosen_node.clone();
    let id = install_id(&app)?;

    // Start the baseline check before session/config validation, then await it
    // after the real-server preflight. This keeps the comparison before any
    // Windows route change while overlapping it with Xray startup work.
    let baseline_task = tauri::async_runtime::spawn(crate::egress::public_egress_ip());
    let session_val = tokio::select! {
        result = request_in_session(
            &app,
            Method::POST,
            "/vpn/session",
            Some(json!({
                "node_code": chosen_node,
                "install_id": id
            })),
            true,
            false,
            Some(generation),
        ) => result,
        _ = wait_for_connect_cancel() => {
            baseline_task.abort();
            return Err(CONNECTION_CANCELLED.into());
        }
    };
    let session_val = match session_val {
        Ok(value) => value,
        Err(error) => {
            baseline_task.abort();
            return Err(format!("Не удалось открыть сессию VPN: {error}"));
        }
    };

    // Every failure after creating a server session must revoke the session.
    // This prevents exhausted device slots after invalid configs, missing
    // components or unexpected Xray startup failures.
    let connection_result: Result<TunnelMetrics, String> = async {
        let session = session_val.get("session").unwrap_or(&session_val);
        let host = session
            .get("server")
            .and_then(Value::as_str)
            .ok_or("Сервер не вернул адрес VPN.")?;
        // The endpoint port is only used to time one TCP handshake for the
        // displayed latency; the tunnel itself is configured from `session`.
        let endpoint_port = session
            .get("port")
            .and_then(Value::as_u64)
            .filter(|port| (1..=65535).contains(port))
            .unwrap_or(443) as u16;
        // Detect a routing loop before installing TUN routes: the endpoint
        // must remain reachable through the physical gateway. The check shells
        // out to Windows networking and starts now, so it runs beside the
        // preflight instead of adding its own second to every connection.
        let routing_loop_task = {
            let endpoint = host.to_string();
            tauri::async_runtime::spawn(async move {
                crate::tun_health::detect_routing_loop(&endpoint).await
            })
        };
        let server_name = session
            .get("display_name")
            .or_else(|| session.get("name"))
            .and_then(Value::as_str)
            .unwrap_or(host)
            .to_string();
        let country = session
            .get("country")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        // Server inbound and public egress IP often differ (NAT, relays, reverse proxies).
        let mut xray_config =
            build_tun_config_split(session, bypass_ru, ad_block, dns_mode, &split_apps)?;
        // The port is bound only on localhost, and its secret is unique for
        // each connection. No listener is exposed on a physical/LAN adapter.
        let reservation = std::net::TcpListener::bind(("127.0.0.1", 0))
            .map_err(|_| "Не удалось подготовить локальную проверку VPN.")?;
        let probe_port = reservation
            .local_addr()
            .map_err(|_| "Не удалось определить локальный порт проверки VPN.")?
            .port();
        let probe_password = Uuid::new_v4().simple().to_string();
        add_attestation_http_inbound(
            &mut xray_config,
            probe_port,
            "bymevpn",
            &probe_password,
        )?;
        // Xray owns this port after startup. There remains a small bind race;
        // it is detected via a failed native verification, never green status.
        drop(reservation);

        let app_dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        fs::create_dir_all(&app_dir).map_err(|e| e.to_string())?;
        let config_path = app_dir.join("active_tunnel.json");
        fs::write(
            &config_path,
            serde_json::to_vec_pretty(&xray_config).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;

        #[cfg(windows)]
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        #[cfg(not(windows))]
        const CREATE_NO_WINDOW: u32 = 0;

        // Report the network round trip to the server endpoint, here and not
        // after the TUN exists. Once Xray owns the default route its own stack
        // answers the handshake locally, so the same measurement read as a
        // meaningless "1 ms" for every server. Taken before any route change it
        // is the real distance, and it runs beside the preflight below.
        let latency_host = host.to_string();
        let latency_task = tauri::async_runtime::spawn(async move {
            measure_tcp_rtt(&latency_host, endpoint_port, Duration::from_millis(900)).await
        });

        // The preflight below parses and runs this exact configuration, so a
        // separate `xray run -test` launch only added a cold process start to
        // every connection without catching anything the preflight misses.
        cancellation_requested()?;

        // Preflight the REAL selected VPN outbound while Windows networking
        // is untouched. A broken VLESS/Reality/Hysteria server must never be
        // allowed to install a default route that blackholes all PC traffic.
        let preflight_config = preflight_attestation_config(&xray_config)?;
        let preflight_path = app_dir.join(format!("preflight-{}.json", Uuid::new_v4()));
        fs::write(
            &preflight_path,
            serde_json::to_vec(&preflight_config).map_err(|e| e.to_string())?,
        )
        .map_err(|_| "Не удалось создать локальный тест сервера VPN.")?;
        let _temporary_config = TemporaryConfig(preflight_path.clone());

        // A successful preflight for this exact endpoint and protocol is still
        // valid, so a reconnect skips another Xray process start and another
        // HTTPS round trip. Any different config is always checked again.
        let preflight_key = server_ping_cache_key(&chosen_node, session);
        let log_diagnosis = |path: &std::path::Path| {
            crate::tun_health::xray_failure_diagnosis(path)
                .map(|cause| format!(" Причина: {cause}."))
                .unwrap_or_default()
        };
        if preflight_cache_hit(&preflight_key) {
            remember_preflight(preflight_key);
            cancellation_requested()?;
        } else {
            let startup_log = app_dir.join("xray_startup.log");

            // Preserve preflight failures for local diagnostics, overwriting the
            // log only when the real TUN stage starts. Never upload raw Xray logs.
            let preflight_log = fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&startup_log)
                .map_err(|_| "Не удалось открыть журнал проверки VPN.")?;
            let preflight_stdout = preflight_log
                .try_clone()
                .map_err(|_| "Не удалось подготовить журнал проверки VPN.")?;
            let mut preflight_child = std::process::Command::new(runtime_dir.join("xray.exe"))
                .current_dir(&runtime_dir)
                .env("XRAY_LOCATION_ASSET", &runtime_dir)
                .args(["run", "-config"])
                .arg(&preflight_path)
                .stdout(std::process::Stdio::from(preflight_stdout))
                .stderr(std::process::Stdio::from(preflight_log))
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|_| "Не удалось запустить проверку VPN-сервера.")?;
            #[cfg(windows)]
            let preflight_job = match crate::windows_job::ChildJob::attach(&preflight_child) {
                Ok(job) => job,
                Err(error) => {
                    let _ = preflight_child.kill();
                    let _ = preflight_child.wait();
                    return Err(error);
                }
            };
            let preflight_process_running = matches!(preflight_child.try_wait(), Ok(None));
            let preflight_listener_ready = preflight_process_running
                && wait_for_probe_listener(probe_port, Duration::from_millis(600)).await;
            let preflight_server_reachable = preflight_listener_ready
                && tokio::select! {
                    reachable = preflight_xray_server(probe_port, &probe_password) => reachable,
                    _ = wait_for_connect_cancel() => false,
                };
            // Shut down the process with NO TUN before enabling the system route.
            let _ = preflight_child.kill();
            let _ = preflight_child.wait();
            #[cfg(windows)]
            drop(preflight_job);
            // Windows networking is still untouched here, so a cancelled attempt can
            // return without any rollback beyond the session revoke below.
            cancellation_requested()?;
            if !preflight_process_running {
                return Err(format!(
                    "Xray завершился во время локальной проверки сервера.{} Маршруты Windows не менялись. Журнал: {}. Попробуйте другой сервер.",
                    log_diagnosis(&startup_log),
                    startup_log.display()
                ));
            }
            if !preflight_listener_ready {
                return Err(format!(
                    "Xray не открыл локальный порт проверки за 4 секунды.{} Маршруты Windows не менялись. Журнал: {}. Попробуйте другой сервер.",
                    log_diagnosis(&startup_log),
                    startup_log.display()
                ));
            }
            if !preflight_server_reachable {
                return Err(format!(
                    "Выбранный сервер не передал проверочный HTTPS-запрос через свой протокол.{} Маршруты Windows не менялись. Журнал: {}. Попробуйте другой сервер или проверьте его параметры.",
                    log_diagnosis(&startup_log),
                    startup_log.display()
                ));
            }
            remember_preflight(preflight_key);
        }

        // A missing external baseline is not a tunnel failure by itself, but
        // it must remain explicitly unverified. Join before TUN route changes
        // so this request can never accidentally measure the VPN egress.
        // A slow baseline lookup must never hold the tunnel hostage; without it
        // the connection stays explicitly unverified until the next probe.
        let baseline_ip = match tokio::time::timeout(Duration::from_millis(300), baseline_task)
            .await
        {
            Ok(Ok(Ok(ip))) => Some(ip),
            _ => None,
        };

        let routing_loop = tokio::select! {
            _ = wait_for_connect_cancel() => return Err(CONNECTION_CANCELLED.into()),
            detected = routing_loop_task => detected.unwrap_or(false),
        };
        if routing_loop {
            return Err(
                "Часть сети уже перехвачена туннелем, поэтому маршрут до сервера не проложен. Отключите VPN и подключитесь снова."
                    .into(),
            );
        }

        // Preserve bounded, local diagnostics for failures that happen only
        // after the preflight succeeds (Wintun, routes, WFP, DNS).
        // This log is private to the current Windows profile and is reset on
        // each connection attempt. Never transmit it automatically.
        let log_path = app_dir.join("xray_startup.log");
        let xray_log = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&log_path)
            .map_err(|e| format!("Не удалось открыть локальный журнал Xray: {e}"))?;
        let xray_stdout = xray_log
            .try_clone()
            .map_err(|e| format!("Не удалось подготовить журнал Xray: {e}"))?;
        cancellation_requested()?;
        let mut child = match std::process::Command::new(runtime_dir.join("xray.exe"))
            .current_dir(&runtime_dir)
            .env("XRAY_LOCATION_ASSET", &runtime_dir)
            .args(["run", "-config"])
            .arg(&config_path)
            .stdout(std::process::Stdio::from(xray_stdout))
            .stderr(std::process::Stdio::from(xray_log))
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
        {
            Ok(child) => child,
            Err(e) => {
                let _ = fs::remove_file(&config_path);
                return Err(format!("Не удалось запустить Xray: {e}"));
            }
        };

        // Own Xray with an OS-level job so a force-killed WebView process cannot
        // leave an orphaned VPN process behind. Failure is fatal, not best-effort.
        #[cfg(windows)]
        let child_job = match crate::windows_job::ChildJob::attach(&child) {
            Ok(job) => job,
            Err(error) => {
                stop_failed_tun(&mut child, &config_path).await?;
                return Err(error);
            }
        };

        // The TUN handoff is one bounded, best-effort window. Wintun creates
        // the adapter a moment after Xray starts, and the first HTTPS request
        // over a fresh route can be slow on a weak link, so an inconclusive
        // check never rolls a running tunnel back. The connection stays and is
        // reported as unverified until the background health probe upgrades
        // it; only definite breakage is a failure.
        let handoff_deadline = tokio::time::Instant::now() + Duration::from_millis(2200);
        // Route inspection shells out to Windows networking, so it runs beside
        // the HTTPS proof instead of after it.
        let routes_task = tauri::async_runtime::spawn(crate::tun_health::inspect());
        // The handshake was measured before the TUN was installed (see
        // `latency_task` above); here it is only collected.
        let mut proof = TunnelProof::ProbeUnavailable;
        let listener_ready = tokio::select! {
            _ = wait_for_connect_cancel() => {
                stop_failed_tun(&mut child, &config_path).await?;
                return Err(CONNECTION_CANCELLED.into());
            }
            ready = crate::egress::wait_for_attestation_listener(
                probe_port,
                Duration::from_millis(400),
            ) => ready,
        };
        if listener_ready {
            // One real HTTPS round trip through both paths. A working server
            // answers in a few hundred milliseconds; anything slower is left
            // to the health probe instead of delaying the connect button.
            proof = tokio::select! {
                _ = wait_for_connect_cancel() => TunnelProof::ProbeUnavailable,
                result = tokio::time::timeout(
                    Duration::from_millis(1200),
                    verify_tunnel_path(baseline_ip, probe_port, &probe_password),
                ) => result.unwrap_or(TunnelProof::ProbeUnavailable),
            };
            if !proof.traffic_confirmed() {
                let left =
                    handoff_deadline.saturating_duration_since(tokio::time::Instant::now());
                if left > Duration::from_millis(350) {
                    proof = tokio::time::timeout(
                        left,
                        verify_tunnel_path(baseline_ip, probe_port, &probe_password),
                    )
                    .await
                    .unwrap_or(proof);
                }
            }
        }
        if connect_cancelled() {
            stop_failed_tun(&mut child, &config_path).await?;
            return Err(CONNECTION_CANCELLED.into());
        }
        // The adapter and its routes appear asynchronously. Judge the tunnel on
        // the settled state instead of its first moment: "adapter missing" a
        // moment after launch is a warm-up, not a broken VPN.
        let mut routes = routes_task.await.unwrap_or_default();
        while routes.definitely_missing()
            && tokio::time::Instant::now() < handoff_deadline
            && !connect_cancelled()
        {
            tokio::time::sleep(Duration::from_millis(120)).await;
            routes = crate::tun_health::inspect().await;
        }
        let initial_ping =
            match tokio::time::timeout(Duration::from_millis(250), latency_task).await {
                Ok(Ok(ping)) => ping,
                _ => None,
            };
        if !matches!(child.try_wait(), Ok(None)) {
            stop_failed_tun(&mut child, &config_path).await?;
            return Err(
                "VPN остановился сразу после запуска. Обычный интернет уже восстановлен — нажмите «Повторить» или выберите другую страну."
                    .into(),
            );
        }
        // A confirmed bypass is not a false alarm: the proof reached the exit
        // through the physical adapter, so this tunnel would leak traffic.
        if proof == TunnelProof::RoutingBypass {
            stop_failed_tun(&mut child, &config_path).await?;
            return Err(
                "Трафик прошёл мимо VPN. Обычный интернет уже восстановлен — нажмите «Повторить» или выберите другую страну."
                    .into(),
            );
        }
        if routes.definitely_missing() {
            stop_failed_tun(&mut child, &config_path).await?;
            return Err(
                "Windows не применила маршруты VPN. Обычный интернет уже восстановлен — нажмите «Повторить» или выберите другую страну."
                    .into(),
            );
        }
        let verified_ip = proof.verified_ip();
        // A physical IPv6 address without a TUN ::/0 route would let IPv6
        // traffic leave outside the tunnel, so such a session is never
        // reported as verified protection.
        let ipv6_protected = !routes.ipv6_unprotected();

        let auth_guard = REFRESH_LOCK.lock().await;
        if let Err(error) = require_same_session(generation, AUTH_GENERATION.load(Ordering::SeqCst)) {
            drop(auth_guard);
            stop_failed_tun(&mut child, &config_path).await?;
            return Err(error);
        }
        // Network round trip to the endpoint (0 when the handshake timed out;
        // the UI keeps that distinct from a measured value).
        let ping = initial_ping.unwrap_or(0);
        let started_at = std::time::Instant::now();
        let active = ActiveTunnel {
            child,
            #[cfg(windows)]
            _job: child_job,
            config_path,
            started_at,
            _node_code: chosen_node,
            server_name: server_name.clone(),
            country: country.clone(),
            server_ip: verified_ip.map(|ip| ip.to_string()).unwrap_or_default(),
            last_egress_probe: std::time::Instant::now(),
            force_egress_probe: false,
            cached_ping_ms: ping,
            baseline_ip,
            egress_verified: verified_ip.is_some(),
            ipv6_protected,
            failed_health_probes: 0,
            probe_port,
            probe_password,
            last_tunnel_proof: proof,
        };
        // The guard lives only for this statement, so no non-Send value is
        // alive across the await below and the command future stays `Send`.
        *state.tunnel.lock().map_err(|e| e.to_string())? = Some(active);

        // The tunnel is verified and owns the default route. Hand the endpoint
        // to the privileged service so the kernel kill switch can keep exactly
        // this address reachable while dropping everything else.
        let kill_switch_enabled =
            load_settings(&app)["killSwitch"] == serde_json::Value::Bool(true);
        crate::protection::on_tunnel_up(
            host.to_string(),
            endpoint_port,
            kill_switch_enabled,
        )
        .await;

        Ok(TunnelMetrics {
            connected: true,
            verified: verified_ip.is_some() && ipv6_protected,
            ipv6_protected,
            proof: proof.status().into(),
            connected_seconds: 0,
            download_mbps: 0.0,
            upload_mbps: 0.0,
            ping_ms: ping,
            server_name,
            country,
            ip: verified_ip.map(|ip| ip.to_string()).unwrap_or_default(),
        })
    }
    .await;
    if connection_result.is_err() {
        if let Ok(dir) = app.path().app_data_dir() {
            let _ = fs::remove_file(dir.join("active_tunnel.json"));
        }
        let _ = request_in_session(
            &app,
            Method::DELETE,
            "/vpn/session",
            None,
            true,
            false,
            Some(generation),
        )
        .await;
    } else if let Ok(mut reconnect) = state.reconnect.lock() {
        reconnect.connected(reconnect_node);
    }
    connection_result
}

#[tauri::command]
pub async fn vpn_stop(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    // Signal the attempt that may still hold the lifecycle gate, then wait for
    // it. Disconnect therefore interrupts a connect instead of queueing behind
    // it until the whole handoff finishes.
    CANCEL_CONNECT.store(true, Ordering::SeqCst);
    let _connection_guard = state.connection_gate.lock().await;
    // Stop the tunnel and hand route/DNS cleanup to a single background task.
    // A second PowerShell pass spawned here used to run beside that one, and the
    // two competed for the same adapter: two process starts to do one job.
    let cleanup = stop_tunnel_and_restore_network(&state).await;
    // Revoke even if route cleanup failed: don't retain an active server slot.
    // Run in the background so disconnect stays instant; a failed revoke is
    // retried on the next connect's session creation.
    let app_for_revoke = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = request(
            &app_for_revoke,
            Method::DELETE,
            "/vpn/session",
            None,
            true,
            false,
        )
        .await;
    });
    CANCEL_CONNECT.store(false, Ordering::SeqCst);
    cleanup
}

#[tauri::command]
pub async fn vpn_status(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TunnelMetrics, String> {
    // A health probe takes seconds, so a status poll never holds the lifecycle
    // gate: a disconnect must not queue behind it. Every result below is
    // applied only while the same tunnel (`started_at`) is still active, and
    // route repair takes the gate without waiting.
    let _probe_guard = state.status_probe_gate.lock().await;
    let mut revoke_session = false;
    // This is evidence of an actual Xray server path AND the normal Windows
    // TUN path to the SAME HTTPS endpoint. Do not equate a changing WAN IP
    // with VPN connectivity. Keep the lock free during network requests.
    let probe = {
        let lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        lock.as_ref().and_then(|active| {
            let due = active.force_egress_probe
                || active.last_egress_probe.elapsed() >= Duration::from_secs(20);
            due.then(|| {
                (
                    active.started_at,
                    active.baseline_ip,
                    active.probe_port,
                    active.probe_password.clone(),
                )
            })
        })
    };
    if let Some((started_at, baseline_ip, port, password)) = probe {
        // Latency is measured once, when the tunnel becomes usable. Re-measuring
        // it on every status poll kept a second HTTPS round trip alive for the
        // whole session, and the number it produced moved for no user benefit.
        let result = verify_tunnel_path(baseline_ip, port, &password).await;
        // A timeout, a failed DNS lookup or an unavailable PowerShell command
        // cannot restart a tunnel that demonstrably carries traffic. Only a
        // definite Windows routing problem counts here; the strict evidence is
        // reserved for the user-facing diagnostics.
        let routes = if result.traffic_confirmed() {
            Some(crate::tun_health::inspect().await)
        } else {
            None
        };
        let path_ready = routes
            .as_ref()
            .is_some_and(|routes| !routes.definitely_missing());
        let ipv6_protected = routes
            .as_ref()
            .is_some_and(|routes| !routes.ipv6_unprotected());
        let mut lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        if let Some(active) = lock.as_mut() {
            if active.started_at == started_at {
                active.last_egress_probe = std::time::Instant::now();
                active.force_egress_probe = false;
                active.last_tunnel_proof = result;
                active.egress_verified = path_ready && result.verified_ip().is_some();
                active.ipv6_protected = ipv6_protected;
                let restart = should_restart_after_health_probe(
                    result,
                    path_ready,
                    &mut active.failed_health_probes,
                );
                active.server_ip = if active.egress_verified {
                    result
                        .verified_ip()
                        .map(|ip| ip.to_string())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                if restart {
                    // A single missed external probe is transient noise. A
                    // confirmed bypass remains fail-closed; repeated transfer
                    // failures restart through the watchdog's auto-reconnect.
                    let _ = active.child.kill();
                    let _ = active.child.wait();
                    if let Some(active) = lock.take() {
                        let _ = fs::remove_file(active.config_path);
                        revoke_session = true;
                    }
                }
            }
        }
    }
    let active_info = {
        let mut lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        let exited = match lock.as_mut() {
            Some(active) => active
                .child
                .try_wait()
                .map(|status| status.is_some())
                .unwrap_or(true),
            None => false,
        };
        if exited {
            if let Some(active) = lock.take() {
                let _ = fs::remove_file(active.config_path);
                revoke_session = true;
            }
        }
        lock.as_ref().map(|active| {
            (
                active.started_at.elapsed().as_secs(),
                active.server_name.clone(),
                active.country.clone(),
                active.server_ip.clone(),
                active.egress_verified,
                active.ipv6_protected,
                active.cached_ping_ms,
                active.last_tunnel_proof.status().to_string(),
            )
        })
    };
    // A crashed tunnel or an observed routing leak must release its server
    // session as well as its local process and config. Never await HTTP while
    // holding the tunnel Mutex.
    let mut recovery_failed = state
        .network_recovery_required
        .lock()
        .map(|required| *required)
        .unwrap_or(true);
    if revoke_session {
        // Never remove routes while a connect or disconnect owns the network,
        // and never make this poll wait for one: repair only when the gate is
        // free, otherwise the watchdog retries on its next tick.
        if let Ok(_gate) = state.connection_gate.try_lock() {
            // Never leave the UI falsely connected if Windows refuses our
            // route cleanup: report a disconnected process and a repair state.
            recovery_failed = crate::tun_health::cleanup_bymevpn_routes_after_exit()
                .await
                .is_err();
            if let Ok(mut required) = state.network_recovery_required.lock() {
                *required = recovery_failed;
            }
        }
        // The revoke runs without the lifecycle gate, so a slow HTTP round
        // trip can never delay a disconnect the user just requested.
        let _ = request(&app, Method::DELETE, "/vpn/session", None, true, false).await;
    }
    if let Some((elapsed, server_name, country, ip, verified, ipv6_protected, ping, proof)) =
        active_info
    {
        return Ok(TunnelMetrics {
            connected: true,
            verified: verified && ipv6_protected,
            ipv6_protected,
            proof,
            connected_seconds: elapsed,
            download_mbps: 0.0,
            upload_mbps: 0.0,
            ping_ms: ping,
            server_name,
            country,
            ip,
        });
    }
    Ok(TunnelMetrics {
        connected: false,
        verified: false,
        ipv6_protected: true,
        proof: if recovery_failed {
            "network_recovery_required".into()
        } else {
            "disconnected".into()
        },
        connected_seconds: 0,
        download_mbps: 0.0,
        upload_mbps: 0.0,
        ping_ms: 0,
        server_name: String::new(),
        country: String::new(),
        ip: String::new(),
    })
}

/// Called by the native watchdog when Windows reports that a different
/// physical interface now carries public traffic (Wi-Fi → Ethernet, a new
/// Wi-Fi network) or that the link disappeared and came back.
///
/// The Android client re-probes routes the moment ConnectivityManager reports
/// a network change; without this, a desktop tunnel kept serving the previous
/// adapter's proof for up to 20 seconds and then waited out a reconnect
/// backoff earned by a network that no longer existed.
///
/// `link_available` is false while the machine is offline: the pending probe is
/// still forced (so a dead tunnel is noticed), but the reconnect timer is only
/// reset once there is a path to try it on.
pub fn on_physical_network_change(app: &AppHandle, link_available: bool) {
    let state = app.state::<AppState>();
    if let Ok(mut tunnel) = state.tunnel.lock() {
        if let Some(active) = tunnel.as_mut() {
            active.force_egress_probe = true;
            // Fresh path, fresh evidence: a probe that failed on the old link
            // must not count towards restarting this one.
            active.failed_health_probes = 0;
        }
    }
    if link_available {
        if let Ok(mut reconnect) = state.reconnect.lock() {
            reconnect.retry_now();
        }
    }
}

/// Called only by the native watchdog after it has confirmed the tunnel is
/// down. A successful user-initiated connection arms recovery; a manual stop
/// disarms it. Failed initial connects therefore never trigger background
/// retries.
pub async fn auto_reconnect_if_due(app: AppHandle) {
    let state = app.state::<AppState>();
    let enabled = load_settings(&app)
        .get("autoReconnect")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let node_code = state
        .reconnect
        .lock()
        .ok()
        .and_then(|mut reconnect| reconnect.due_node(enabled, std::time::Instant::now()));
    if let Some(node_code) = node_code {
        let _ = vpn_start_inner(app.clone(), &app.state::<AppState>(), Some(node_code), true).await;
    }
}

/// Read-only local checks for a user-initiated diagnostics dialog. Never
/// return a subscription URL, a key, an IP address, or the raw Xray log.
#[tauri::command]
pub async fn vpn_health_report(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Value, String> {
    let (process_tracked, baseline_ip, tunnel_started_at, probe_auth) = {
        let guard = state.tunnel.lock().map_err(|e| e.to_string())?;
        match guard.as_ref() {
            Some(tunnel) => (
                true,
                tunnel.baseline_ip,
                Some(tunnel.started_at),
                Some((tunnel.probe_port, tunnel.probe_password.clone())),
            ),
            None => (false, None, None, None),
        }
    };
    let baseline_known = baseline_ip.is_some();
    let routes = crate::tun_health::inspect().await;
    // A log keyword is not a DNS probe. Check the OS resolver explicitly,
    // and do not run an unrelated network test when the tunnel is stopped.
    let dns_resolution = if process_tracked {
        crate::tun_health::dns_resolution_check().await
    } else {
        None
    };
    // The manual diagnostic cannot claim a tunnel from a changing WAN IP:
    // it must reach the configured Xray outbound via a credentialed loopback
    // proxy, then observe the same exit through Windows' ordinary TUN route.
    let (egress_probe, ip_verified, runtime_healthy) = if let Some((port, password)) = probe_auth {
        let _probe_guard = state.status_probe_gate.lock().await;
        let proof = verify_tunnel_path(baseline_ip, port, &password).await;
        let route_dns_ok = crate::tun_health::health_proves_connection(
            &routes,
            dns_resolution,
            true,
            proof.traffic_confirmed(),
        );
        let mut lock = state.tunnel.lock().map_err(|e| e.to_string())?;
        let mut verified = false;
        if let Some(tunnel) = lock
            .as_mut()
            .filter(|active| Some(active.started_at) == tunnel_started_at)
        {
            verified = route_dns_ok
                && proof.verified_ip().is_some()
                && matches!(tunnel.child.try_wait(), Ok(None));
            tunnel.last_tunnel_proof = proof;
            tunnel.last_egress_probe = std::time::Instant::now();
            tunnel.egress_verified = verified;
            tunnel.ipv6_protected = !routes.ipv6_unprotected();
            tunnel.server_ip = if verified {
                proof
                    .verified_ip()
                    .map(|ip| ip.to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            };
        }
        (proof.status(), verified, verified)
    } else {
        ("not_running", false, false)
    };
    let hint = if process_tracked {
        app.path()
            .app_data_dir()
            .ok()
            .map(|path| crate::tun_health::startup_log_hint(&path.join("xray_startup.log")))
            .unwrap_or("unknown")
    } else {
        "unknown"
    };
    let network_recovery_required = state
        .network_recovery_required
        .lock()
        .map(|required| *required)
        .unwrap_or(true);
    let ipv6_protected = !routes.ipv6_unprotected();
    Ok(json!({
        "process_tracked": process_tracked,
        "ip_verified": ip_verified,
        "baseline_known": baseline_known,
        "adapter": routes.adapter,
        "ipv4_default": routes.ipv4_default,
        "ipv6_default": routes.ipv6_default,
        "physical_ipv6": routes.physical_ipv6,
        "ipv6_leak": routes.ipv6_leak,
        "ipv6_protected": ipv6_protected,
        "effective_ipv4": routes.effective_ipv4,
        "dns_resolution": dns_resolution,
        "egress_probe": egress_probe,
        "runtime_healthy": runtime_healthy,
        "network_recovery_required": network_recovery_required,
        "xray_hint": hint
    }))
}

#[cfg(windows)]
fn startup_value() -> Result<String, String> {
    let exe = std::env::current_exe()
        .map_err(|e| format!("Не удалось определить путь приложения: {e}"))?;
    Ok(format!("\"{}\"", exe.display()))
}

#[tauri::command]
pub fn startup_enabled() -> Result<bool, String> {
    #[cfg(windows)]
    {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        let key = match RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        {
            Ok(key) => key,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!("Не удалось прочитать автозапуск: {e}")),
        };
        let current: String = match key.get_value("ByMeVPN.Desktop") {
            Ok(value) => value,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("Не удалось прочитать запись автозапуска: {e}")),
        };
        Ok(current == startup_value()?)
    }
    #[cfg(not(windows))]
    {
        Err("Автозапуск доступен только в Windows.".into())
    }
}

#[tauri::command]
pub fn set_startup(enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use winreg::{enums::HKEY_CURRENT_USER, RegKey};
        let (key, _) = RegKey::predef(HKEY_CURRENT_USER)
            .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
            .map_err(|e| format!("Не удалось открыть автозапуск: {e}"))?;
        let expected = startup_value()?;
        let current: String = match key.get_value("ByMeVPN.Desktop") {
            Ok(value) => value,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("Не удалось прочитать запись автозапуска: {e}")),
        };
        if !current.is_empty() && current != expected {
            return Err("Запись автозапуска принадлежит другой копии ByMeVPN.".into());
        }
        if enabled {
            key.set_value("ByMeVPN.Desktop", &expected)
                .map_err(|e| format!("Не удалось включить автозапуск: {e}"))?;
        } else if !current.is_empty() {
            key.delete_value("ByMeVPN.Desktop")
                .map_err(|e| format!("Не удалось выключить автозапуск: {e}"))?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Err("Автозапуск доступен только в Windows.".into())
    }
}

#[tauri::command]
pub fn window_minimize(window: tauri::WebviewWindow) -> Result<(), String> {
    window.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn window_toggle_maximize(window: tauri::WebviewWindow) -> Result<(), String> {
    if window.is_maximized().map_err(|e| e.to_string())? {
        window.unmaximize().map_err(|e| e.to_string())
    } else {
        window.maximize().map_err(|e| e.to_string())
    }
}

#[tauri::command]
pub fn window_close(app: AppHandle, window: tauri::WebviewWindow) -> Result<(), String> {
    if load_settings(&app)["stayConnectedInBackground"] == Value::Bool(true) {
        window.hide().map_err(|e| e.to_string())
    } else {
        window.close().map_err(|e| e.to_string())
    }
}

#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let parsed = reqwest::Url::parse(&url).map_err(|_| "Некорректная ссылка.".to_string())?;
    let host = parsed.host_str().unwrap_or_default();
    let is_allowed_host = matches!(
        host,
        "t.me" | "bymevpn-site.duckdns.org" | "bymevpn.duckdns.org"
    ) || host == "yookassa.ru"
        || host.ends_with(".yookassa.ru")
        || host == "yoomoney.ru"
        || host.ends_with(".yoomoney.ru");

    if parsed.scheme() != "https"
        || !is_allowed_host
        || parsed.port().is_some_and(|port| port != 443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(
            "Разрешено открывать только официальные HTTPS-ссылки ByMeVPN, Telegram и оплаты."
                .into(),
        );
    }

    #[cfg(windows)]
    {
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", parsed.as_str()])
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Не удалось открыть ссылку в браузере: {e}"))
    }
    #[cfg(not(windows))]
    {
        Err("Открытие внешних ссылок поддерживается в Windows-приложении.".into())
    }
}

#[tauri::command]
pub fn open_support_email(is_russian: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", support_mailto(is_russian)])
            .spawn()
            .map(|_| ())
            .map_err(|_| "Не удалось открыть почтовое приложение.".to_string())
    }
    #[cfg(not(windows))]
    {
        Err("Открытие почтового приложения поддерживается в Windows.".into())
    }
}

fn support_mailto(is_russian: bool) -> &'static str {
    if is_russian {
        "mailto:support@bymevpn.com?subject=%D0%9F%D0%BE%D0%B4%D0%B4%D0%B5%D1%80%D0%B6%D0%BA%D0%B0%20ByMeVPN"
    } else {
        "mailto:support@bymevpn.com?subject=ByMeVPN%20support"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renewal_changes_are_accepted_only_with_explicit_server_confirmation() {
        assert_eq!(renewal_status(&json!({"auto_renew": true})).unwrap(), true);
        assert!(renewal_status(&json!({"auto_renew": "false"})).is_err());
        assert!(renewal_can_enable(&json!({"can_enable": true})).unwrap());
        assert!(!renewal_can_enable(&json!({"can_enable": false})).unwrap());
        assert!(renewal_can_enable(&json!({"can_enable": 1})).is_err());
        assert!(confirm_renewal_activation(&json!({"enabled": true, "auto_renew": true})).is_ok());
        assert!(
            confirm_renewal_activation(&json!({"enabled": true, "auto_renew": false})).is_err()
        );
        assert!(confirm_renewal_cancellation(
            &json!({"cancelled": true, "auto_renew": false, "paid_access_preserved": true})
        )
        .is_ok());
        assert!(
            confirm_renewal_cancellation(&json!({"cancelled": true, "auto_renew": false})).is_err()
        );
    }

    #[test]
    fn support_email_subject_matches_selected_language() {
        assert_eq!(
            support_mailto(true),
            "mailto:support@bymevpn.com?subject=%D0%9F%D0%BE%D0%B4%D0%B4%D0%B5%D1%80%D0%B6%D0%BA%D0%B0%20ByMeVPN"
        );
        assert_eq!(
            support_mailto(false),
            "mailto:support@bymevpn.com?subject=ByMeVPN%20support"
        );
    }

    #[test]
    fn protected_retry_rejects_a_changed_account_session() {
        assert!(require_same_session(7, 7).is_ok());
        assert!(require_same_session(7, 8).is_err());
    }

    #[test]
    fn preflight_cache_is_scoped_to_the_endpoint_config() {
        let config = json!({"protocol":"vless","server":"vpn.example","port":443});
        let key = server_ping_cache_key("node-a", &config);
        let other = server_ping_cache_key(
            "node-a",
            &json!({"protocol":"vless","server":"vpn2.example","port":443}),
        );
        assert_ne!(key, other);
        remember_preflight(key.clone());
        assert!(preflight_cache_hit(&key));
        assert!(!preflight_cache_hit(&other));
    }

    #[test]
    fn tunnel_recovery_ignores_one_probe_miss_but_keeps_routing_leaks_fail_closed() {
        let mut failures = 0;
        assert!(!should_restart_after_health_probe(
            TunnelProof::ProxyUnreachable,
            false,
            &mut failures,
        ));
        assert_eq!(failures, 1);
        assert!(!should_restart_after_health_probe(
            TunnelProof::ProbeUnavailable,
            false,
            &mut failures,
        ));
        assert_eq!(failures, 0);

        assert!(!should_restart_after_health_probe(
            TunnelProof::ProxyUnreachable,
            false,
            &mut failures,
        ));
        assert!(should_restart_after_health_probe(
            TunnelProof::TunUnreachable,
            false,
            &mut failures,
        ));
        assert_eq!(failures, 2);

        let ip = "198.51.100.8".parse().unwrap();
        assert!(!should_restart_after_health_probe(
            TunnelProof::Verified(ip),
            true,
            &mut failures,
        ));
        assert_eq!(failures, 0);
        assert!(should_restart_after_health_probe(
            TunnelProof::RoutingBypass,
            false,
            &mut failures,
        ));
    }

    #[test]
    fn reconnect_uses_bounded_backoff_only_after_a_successful_connection() {
        let now = std::time::Instant::now();
        let mut reconnect = ReconnectState::default();
        assert_eq!(reconnect.due_node(true, now), None);

        reconnect.connected("node-de".into());
        assert_eq!(reconnect.due_node(true, now), None);
        assert_eq!(reconnect.due_node(true, now + Duration::from_secs(1)), None);
        assert_eq!(
            reconnect.due_node(true, now + Duration::from_secs(2)),
            Some("node-de".into())
        );
        assert_eq!(reconnect.due_node(true, now + Duration::from_secs(5)), None);
        assert_eq!(
            reconnect.due_node(true, now + Duration::from_secs(6)),
            Some("node-de".into())
        );
        for (before, due) in [(13, 14), (29, 30), (59, 60), (89, 90)] {
            assert_eq!(
                reconnect.due_node(true, now + Duration::from_secs(before)),
                None
            );
            assert_eq!(
                reconnect.due_node(true, now + Duration::from_secs(due)),
                Some("node-de".into())
            );
        }
    }

    #[test]
    fn a_network_switch_drops_a_backoff_earned_on_the_old_link() {
        let mut reconnect = ReconnectState::default();
        let now = std::time::Instant::now();
        reconnect.connected("de-fra".into());
        assert_eq!(reconnect.due_node(true, now), None);
        assert_eq!(
            reconnect.due_node(true, now + Duration::from_secs(2)),
            Some("de-fra".to_string())
        );
        // The next retry is 4 s away; a new physical path must not wait it out.
        assert_eq!(reconnect.due_node(true, now + Duration::from_secs(3)), None);
        reconnect.retry_now();
        assert_eq!(
            reconnect.due_node(true, std::time::Instant::now()),
            Some("de-fra".to_string())
        );
    }

    #[test]
    fn a_manual_stop_is_not_overridden_by_a_network_signal() {
        let mut reconnect = ReconnectState::default();
        reconnect.connected("de-fra".into());
        reconnect.manually_stopped();
        reconnect.retry_now();
        assert_eq!(reconnect.due_node(true, std::time::Instant::now()), None);
    }

    #[test]
    fn reconnect_stops_when_disabled_or_manually_disconnected() {
        let now = std::time::Instant::now();
        let mut reconnect = ReconnectState::default();
        reconnect.connected("auto".into());
        assert_eq!(reconnect.due_node(false, now), None);
        assert_eq!(reconnect.due_node(true, now), None);
        assert_eq!(
            reconnect.due_node(true, now + Duration::from_secs(2)),
            Some("auto".into())
        );
        reconnect.manually_stopped();
        assert_eq!(
            reconnect.due_node(true, now + Duration::from_secs(60)),
            None
        );
    }

    #[test]
    fn queued_reconnect_is_cancelled_by_manual_stop_or_server_change() {
        let mut reconnect = ReconnectState::default();
        reconnect.connected("node-a".into());
        let queued = Some("node-a".to_string());
        assert!(reconnect.permits_retry(true, &queued));
        assert!(!reconnect.permits_retry(false, &queued));
        reconnect.manually_stopped();
        assert!(!reconnect.permits_retry(true, &queued));
        reconnect.connected("node-b".into());
        assert!(!reconnect.permits_retry(true, &queued));
    }

    #[test]
    fn server_catalog_accepts_android_and_backend_response_envelopes() {
        assert_eq!(
            server_array(&json!({"servers":[{"node_code":"nl"}]}))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            server_array(&json!({"data":{"servers":[{"node_code":"nl"}]}}))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            server_array(&json!({"raw_array":[{"node_code":"nl"}]}))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(server_array(&json!([{"node_code":"nl"}])).unwrap().len(), 1);
        assert!(server_array(&json!({"subscription_url":null})).is_none());
    }

    #[test]
    fn startup_cleanup_removes_only_stale_server_ping_configs() {
        let dir = std::env::temp_dir().join(format!("bymevpn-ping-cleanup-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("server-ping-old.json");
        let unrelated = dir.join("settings.json");
        let other_extension = dir.join("server-ping-old.txt");
        fs::write(&stale, "secret probe config").unwrap();
        fs::write(&unrelated, "user settings").unwrap();
        fs::write(&other_extension, "keep").unwrap();

        cleanup_stale_server_ping_configs(&dir);

        assert!(!stale.exists());
        assert!(unrelated.exists());
        assert!(other_extension.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn packaged_runtime_layout_resolves_new_and_legacy_tauri_paths() {
        let root = std::path::Path::new("ByMeVPN-installation");
        let candidates = bundled_runtime_candidates(root);
        assert_eq!(candidates[0], root.join("vendor/runtime/windows-x64"));
        assert_eq!(candidates[1], root.join("_up_/vendor/runtime/windows-x64"));
    }

    #[test]
    fn settings_are_type_safe_and_unsupported_features_stay_disabled() {
        assert!(validate_setting("bypassRu", &json!(true)).is_ok());
        assert!(validate_setting("bypassRu", &json!("true")).is_err());
        assert!(validate_setting("autoReconnect", &json!(true)).is_ok());
        assert!(validate_setting("autoReconnect", &json!("yes")).is_err());
        assert!(validate_setting("stayConnectedInBackground", &json!(true)).is_ok());
        assert!(validate_setting("stayConnectedInBackground", &json!("yes")).is_err());
        assert!(validate_setting("selectedServerCode", &json!("node_de-1")).is_ok());
        assert!(validate_setting("selectedServerCode", &json!("../settings")).is_err());
        assert!(validate_setting("killSwitch", &json!(true)).is_err());
        assert!(validate_setting("adBlock", &json!("unknown")).is_err());
        assert!(validate_setting("language", &json!("fr")).is_err());
        assert!(validate_setting("language", &json!("system")).is_ok());
        assert_eq!(default_settings()["language"], "system");
        assert!(validate_setting("dnsMode", &json!("adguard")).is_ok());
        assert!(validate_setting("dnsMode", &json!("fake")).is_err());
        assert_eq!(default_settings()["bypassRu"], true);
        assert_eq!(default_settings()["autoReconnect"], true);
        assert_eq!(default_settings()["stayConnectedInBackground"], true);
        assert_eq!(default_settings()["adBlock"], "none");
    }

    #[test]
    fn login_accepts_null_name_and_uses_email_as_display_name() {
        let auth = parse_auth(&json!({"access":"access", "refresh":"refresh", "user":{
            "id":"1", "email":"tester@example.com", "name":null
        }}))
        .unwrap();
        assert_eq!(auth.user.name, "tester");
    }

    #[test]
    fn android_user_id_and_subscription_device_limit_are_supported() {
        let auth = parse_auth(&json!({
            "access":"access", "refresh":"refresh",
            "user":{"user_id":42, "email":"tester@example.com","name":null},
            "subscription":{"status":"active","plan_code":"12m_d5","auto_renew":true,
                "trial_unavailable_reason":"trial_already_used"}
        }))
        .unwrap();
        assert_eq!(auth.user.id, json!(42));
        let sub = auth.subscription.unwrap();
        assert_eq!(sub.max_devices, 5);
        assert_eq!(sub.auto_renew, Some(true));
        assert_eq!(
            sub.trial_unavailable_reason.as_deref(),
            Some("trial_already_used")
        );
        let invalid = normalized_subscription_value(&json!({
            "status":"active", "plan_code":"abc_d999"
        }));
        assert!(invalid.get("max_devices").is_none());
    }

    #[test]
    fn server_device_identity_is_preserved_without_a_raw_hwid_or_install_id() {
        let confirmed = json!({"id":"42","is_current":true,"device_model":"Desktop"});
        let obj = confirmed.as_object().unwrap();
        assert!(device_is_current(obj, "local-install-uuid"));
        let others = json!({"id":"43","is_current":false,"install_id":"local-install-uuid"});
        assert!(!device_is_current(
            others.as_object().unwrap(),
            "local-install-uuid"
        ));
        let legacy = json!({"id":"44","install_id":"local-install-uuid"});
        assert!(device_is_current(
            legacy.as_object().unwrap(),
            "local-install-uuid"
        ));
        let unknown = json!({"id":"45"});
        assert!(!device_is_current(
            unknown.as_object().unwrap(),
            "local-install-uuid"
        ));
    }

    #[test]
    fn v2_catalog_accepts_only_exact_backend_owned_skus_and_device_tiers() {
        let catalog = json!({"payment_enabled":true,"raw_array":[
            {"code":"1m_d2","devices":2,"price_rub":89,"days":30},
            {"code":"12m_d2","devices":2,"price_rub":885,"days":450,"purchase_enabled":false},
            {"code":"3m_d5","devices":5,"price_rub":396,"days":120},
            {"code":"6m_d2","devices":2,"price_rub":552,"days":180},
            {"code":"12m_d2","devices":5,"price_rub":1185,"days":450},
            {"code":"month","devices":2,"price_rub":89,"days":30},
            {"code":"3m_d2","devices":2,"price_rub":0,"days":120}
        ]});
        let found = mobile_catalog_plans(&catalog, 2);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0]["code"], "1m_d2");
        assert_eq!(found[0]["purchase_enabled"], true);
        assert_eq!(found[1]["purchase_enabled"], false);
        assert!(mobile_catalog_plans(&catalog, 10).is_empty());
        assert_eq!(mobile_catalog_plans(&catalog, 5).len(), 1);
    }

    #[test]
    fn checkout_url_policy_rejects_untrusted_redirects_and_http() {
        assert!(payment_url_is_allowed("https://yookassa.ru/checkout/test"));
        assert!(payment_url_is_allowed(
            "https://payments.yookassa.ru/checkout/test"
        ));
        assert!(!payment_url_is_allowed("http://yookassa.ru/checkout"));
        assert!(!payment_url_is_allowed("https://yookassa.ru.attacker.net/"));
        assert!(!payment_url_is_allowed("https://evil@yookassa.ru/"));
        assert!(!payment_url_is_allowed("https://yookassa.ru:8443/checkout"));
    }

    #[test]
    fn missing_explicit_payment_capability_disables_checkout() {
        let catalog = json!({"plans":[{"code":"3m_d5","devices":5,"price_rub":396,"days":120}]});
        let found = mobile_catalog_plans(&catalog, 5);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["purchase_enabled"], false);
        assert_eq!(mobile_plan_duration("3m_d5", 5), Some(120));
        assert_eq!(mobile_plan_duration("3m_d2", 5), None);
    }

    #[test]
    fn refresh_only_invalidates_session_for_rejected_credentials() {
        assert!(refresh_status_invalidates_session(StatusCode::UNAUTHORIZED));
        assert!(refresh_status_invalidates_session(StatusCode::FORBIDDEN));
        assert!(!refresh_status_invalidates_session(
            StatusCode::INTERNAL_SERVER_ERROR
        ));
        assert!(!refresh_status_invalidates_session(
            StatusCode::TOO_MANY_REQUESTS
        ));
        assert!(!refresh_status_invalidates_session(StatusCode::BAD_REQUEST));
    }
}
