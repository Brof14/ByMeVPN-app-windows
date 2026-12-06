//! One place that knows where an update attempt stands.
//!
//! The application, the helper that installs the update and the restarted
//! application all read and write this record, so a state that survives a
//! reboot is the only way to answer "did my update finish?" after the window
//! disappeared. It also makes the two failure modes that hurt users impossible:
//!
//! * a second click on "Обновить" while the first one is still working is
//!   refused instead of starting a competing download and a second installer;
//! * a record left behind by a killed process is reclaimed only after it is
//!   provably stale, so an install in progress is never clobbered.
//!
//! The record is written atomically (temporary file, then rename) and holds no
//! URLs, no tokens and no paths beyond the ones the helper itself needs.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// An attempt that has not moved for this long is treated as abandoned: a
/// download plus install never legitimately takes longer.
pub const STALE_AFTER_SECS: u64 = 45 * 60;

const STATE_FILE: &str = "update-state.json";
const REQUEST_FILE: &str = "handoff-request.json";
const ACK_FILE: &str = "handoff-ack.json";
const CONFIRM_FILE: &str = "update-confirm.json";
const LOCK_FILE: &str = "updater.lock";
const BACKUP_DIR: &str = "rollback";

/// The update lifecycle. Each phase is a real step in the app, never a label
/// guessed by the frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Nothing in flight.
    Idle,
    /// Reading the release and downloading the installer.
    Downloading,
    /// Checking the SHA-256 of the bytes on disk.
    Verifying,
    /// A helper owns the update and has confirmed it.
    Handoff,
    /// The installer is replacing files.
    Installing,
    /// The installed files, the service and the IPC are being checked.
    VerifyingInstall,
    /// Starting the new application.
    Launching,
    /// Installed and confirmed by the restarted application.
    Succeeded,
    /// Stopped with an explanation; the previous version still works.
    Failed,
    /// The previous version was restored.
    RolledBack,
}

impl Phase {
    /// Phases that belong to an update currently being carried out.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Phase::Downloading
                | Phase::Verifying
                | Phase::Handoff
                | Phase::Installing
                | Phase::VerifyingInstall
                | Phase::Launching
        )
    }

    pub fn key(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Downloading => "downloading",
            Phase::Verifying => "verifying",
            Phase::Handoff => "handoff",
            Phase::Installing => "installing",
            Phase::VerifyingInstall => "verifying_install",
            Phase::Launching => "launching",
            Phase::Succeeded => "succeeded",
            Phase::Failed => "failed",
            Phase::RolledBack => "rolled_back",
        }
    }
}

/// The persisted record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateState {
    pub phase: Phase,
    /// Version being installed, when one is.
    #[serde(default)]
    pub target_version: Option<String>,
    /// Version that was running when the attempt started.
    #[serde(default)]
    pub previous_version: String,
    /// Stable id for one attempt, quoted in the UI and in the log.
    #[serde(default)]
    pub correlation: String,
    /// Monotonic attempt counter, so a restart loop is visible.
    #[serde(default)]
    pub attempt: u64,
    #[serde(default)]
    pub updated_at: u64,
    /// Stable error code, when the attempt stopped.
    #[serde(default)]
    pub code: Option<String>,
    /// Sentence for the user, when the attempt stopped.
    #[serde(default)]
    pub message: Option<String>,
    /// The restarted application verified itself.
    #[serde(default)]
    pub confirmed: bool,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            target_version: None,
            previous_version: String::new(),
            correlation: String::new(),
            attempt: 0,
            updated_at: now(),
            code: None,
            message: None,
            confirmed: false,
        }
    }
}

/// Why a second attempt was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Busy {
    /// Another attempt is genuinely in progress.
    Running,
}

impl UpdateState {
    pub fn new(previous_version: &str) -> Self {
        Self {
            previous_version: previous_version.to_string(),
            ..Self::default()
        }
    }

    pub fn is_stale(&self, now: u64) -> bool {
        now.saturating_sub(self.updated_at) > STALE_AFTER_SECS
    }

    /// Starts an attempt, or refuses because one is already running.
    pub fn begin(&mut self, target: &str, now: u64) -> Result<(), Busy> {
        if self.phase.is_active() && !self.is_stale(now) {
            return Err(Busy::Running);
        }
        // A new attempt never inherits the previous attempt's outcome.
        self.phase = Phase::Downloading;
        self.target_version = Some(target.to_string());
        self.correlation = uuid::Uuid::new_v4().simple().to_string();
        self.attempt = self.attempt.saturating_add(1);
        self.updated_at = now;
        self.code = None;
        self.message = None;
        self.confirmed = false;
        Ok(())
    }

    pub fn set_phase(&mut self, phase: Phase, now: u64) {
        self.phase = phase;
        self.updated_at = now;
    }

    pub fn fail(&mut self, code: &str, message: &str, now: u64) {
        self.phase = Phase::Failed;
        self.code = Some(code.to_string());
        self.message = Some(message.to_string());
        self.updated_at = now;
    }

    pub fn succeed(&mut self, now: u64) {
        self.phase = Phase::Succeeded;
        self.code = None;
        self.message = None;
        self.updated_at = now;
    }

    pub fn rolled_back(&mut self, code: &str, message: &str, now: u64) {
        self.phase = Phase::RolledBack;
        self.code = Some(code.to_string());
        self.message = Some(message.to_string());
        self.updated_at = now;
    }

    /// Marks the record as read, so the success notice is shown exactly once.
    pub fn acknowledge(&mut self, now: u64) {
        if matches!(
            self.phase,
            Phase::Succeeded | Phase::Failed | Phase::RolledBack
        ) {
            self.phase = Phase::Idle;
            self.updated_at = now;
        }
    }
}

/// What the restarted application concludes from a record it did not write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recovery {
    /// No unfinished or unacknowledged attempt.
    Nothing,
    /// The update did finish while nobody was watching; verify and confirm it.
    Installed { version: String },
    /// The attempt stopped before the new version was installed.
    Interrupted { version: String },
    /// The installation is a version neither the old nor the new one.
    Unknown { current: String, target: String },
    /// A failure that has not been shown yet.
    Failed { code: String, message: String },
    /// A rollback that has not been shown yet.
    RolledBack { code: String, message: String },
}

/// Reads what an unfinished attempt means now that `installed` is running.
pub fn recover(state: &UpdateState, installed: &str) -> Recovery {
    match state.phase {
        Phase::Idle => Recovery::Nothing,
        Phase::Succeeded => Recovery::Installed {
            version: state.target_version.clone().unwrap_or_default(),
        },
        Phase::Failed => Recovery::Failed {
            code: state.code.clone().unwrap_or_default(),
            message: state.message.clone().unwrap_or_default(),
        },
        Phase::RolledBack => Recovery::RolledBack {
            code: state.code.clone().unwrap_or_default(),
            message: state.message.clone().unwrap_or_default(),
        },
        Phase::Downloading | Phase::Verifying => Recovery::Interrupted {
            version: state.previous_version.clone(),
        },
        Phase::Handoff | Phase::Installing | Phase::VerifyingInstall | Phase::Launching => {
            match state.target_version.as_deref() {
                Some(target) if target == installed => Recovery::Installed {
                    version: target.to_string(),
                },
                Some(_target) if state.previous_version == installed => Recovery::Interrupted {
                    version: installed.to_string(),
                },
                Some(target) => Recovery::Unknown {
                    current: installed.to_string(),
                    target: target.to_string(),
                },
                None => Recovery::Nothing,
            }
        }
    }
}

/// The handoff the application writes for its helper. It carries exactly what
/// the helper needs to install one verified file and nothing else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffRequest {
    /// Version the helper must end up with.
    pub version: String,
    /// Version that was running when the update started, for rollback.
    pub previous_version: String,
    pub correlation: String,
    /// Verified installer, inside the update directory.
    pub installer: String,
    /// Expected SHA-256 of that installer.
    pub installer_sha256: String,
    /// Directory the application is installed in.
    pub install_dir: String,
    /// The application's own executable, for the restart.
    pub exe: String,
    /// Where the previous binaries were copied for a rollback.
    pub backup_dir: String,
    /// Directory holding this request, the acknowledgement and the state.
    pub update_dir: String,
    /// The process that must exit before files can be replaced.
    pub parent_pid: u32,
}

/// The helper's answer, written only after it owns the update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffAck {
    pub accepted: bool,
    pub helper_pid: u32,
    pub correlation: String,
}

/// Written by the restarted application once it has verified itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Confirmation {
    pub correlation: String,
    pub version: String,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

pub fn now_secs() -> u64 {
    now()
}

/// `%LOCALAPPDATA%\ByMeVPN\update`, or a temporary directory when the variable
/// is missing (tests and unusual service accounts).
pub fn default_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ByMeVPN")
        .join("update")
}

pub fn state_path(dir: &Path) -> PathBuf {
    dir.join(STATE_FILE)
}

pub fn request_path(dir: &Path) -> PathBuf {
    dir.join(REQUEST_FILE)
}

pub fn ack_path(dir: &Path) -> PathBuf {
    dir.join(ACK_FILE)
}

pub fn confirm_path(dir: &Path) -> PathBuf {
    dir.join(CONFIRM_FILE)
}

pub fn lock_path(dir: &Path) -> PathBuf {
    dir.join(LOCK_FILE)
}

pub fn backup_dir(dir: &Path) -> PathBuf {
    dir.join(BACKUP_DIR)
}

/// Reads the record, or the empty one when it is absent or unreadable. A
/// corrupt record must not stop the application from starting.
pub fn load_at(dir: &Path) -> UpdateState {
    let Ok(bytes) = std::fs::read(state_path(dir)) else {
        return UpdateState::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Writes the record atomically: a half-written file is never read as state.
pub fn save_at(dir: &Path, state: &UpdateState) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    let target = state_path(dir);
    let temporary = target.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(state).map_err(|error| error.to_string())?;
    std::fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    if target.exists() {
        let _ = std::fs::remove_file(&target);
    }
    std::fs::rename(&temporary, &target).map_err(|error| error.to_string())
}

/// Reads a JSON side file (request, acknowledgement, confirmation).
pub fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Writes a JSON side file atomically.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let temporary = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    std::fs::write(&temporary, bytes).map_err(|error| error.to_string())?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&temporary, path).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: u64 = 1_700_000_000;

    #[test]
    fn a_second_click_while_an_attempt_runs_is_refused() {
        let mut state = UpdateState::new("1.2.46");
        state.begin("1.2.48", T0).expect("first attempt");
        assert_eq!(state.begin("1.2.48", T0 + 5), Err(Busy::Running));
        // Same phase, same attempt counter: the refused click changed nothing.
        assert_eq!(state.attempt, 1);
        assert_eq!(state.phase, Phase::Downloading);
    }

    #[test]
    fn an_abandoned_attempt_is_reclaimed_after_it_is_stale() {
        let mut state = UpdateState::new("1.2.46");
        state.begin("1.2.48", T0).expect("first attempt");
        let later = T0 + STALE_AFTER_SECS + 1;
        state.begin("1.2.48", later).expect("reclaimed");
        assert_eq!(state.attempt, 2);
        assert_eq!(state.phase, Phase::Downloading);
    }

    #[test]
    fn each_attempt_gets_its_own_correlation_id() {
        let mut state = UpdateState::new("1.2.46");
        state.begin("1.2.48", T0).expect("first");
        let first = state.correlation.clone();
        assert_eq!(first.len(), 32);
        state.set_phase(Phase::Failed, T0 + 1);
        state.begin("1.2.48", T0 + 2).expect("second");
        assert_ne!(first, state.correlation);
    }

    #[test]
    fn a_finished_attempt_never_keeps_an_error() {
        let mut state = UpdateState::new("1.2.46");
        state.begin("1.2.48", T0).expect("first");
        state.fail("UPDATE_INTEGRITY_FAILED", "bad digest", T0 + 1);
        assert_eq!(state.phase, Phase::Failed);
        state.begin("1.2.48", T0 + 2).expect("retry");
        assert_eq!(state.code, None);
        assert_eq!(state.message, None);
        state.succeed(T0 + 3);
        assert_eq!(state.phase, Phase::Succeeded);
    }

    #[test]
    fn a_reboot_during_install_is_reported_as_the_new_version() {
        let mut state = UpdateState::new("1.2.46");
        state.begin("1.2.48", T0).expect("first");
        state.set_phase(Phase::Installing, T0 + 1);
        assert_eq!(
            recover(&state, "1.2.48"),
            Recovery::Installed {
                version: "1.2.48".to_string()
            }
        );
        // The installer never replaced anything: the old version is intact.
        assert_eq!(
            recover(&state, "1.2.46"),
            Recovery::Interrupted {
                version: "1.2.46".to_string()
            }
        );
        // A version nobody expected is surfaced instead of guessed.
        assert_eq!(
            recover(&state, "1.2.50"),
            Recovery::Unknown {
                current: "1.2.50".to_string(),
                target: "1.2.48".to_string()
            }
        );
    }

    #[test]
    fn a_record_left_by_an_interrupted_download_does_not_claim_success() {
        let mut state = UpdateState::new("1.2.46");
        state.begin("1.2.48", T0).expect("first");
        state.set_phase(Phase::Verifying, T0 + 1);
        assert_eq!(
            recover(&state, "1.2.46"),
            Recovery::Interrupted {
                version: "1.2.46".to_string()
            }
        );
    }

    #[test]
    fn pending_failures_and_rollbacks_are_reported_once() {
        let mut state = UpdateState::new("1.2.46");
        state.begin("1.2.48", T0).expect("first");
        state.fail("UPDATE_DOWNLOAD_FAILED", "нет сети", T0 + 1);
        assert_eq!(
            recover(&state, "1.2.46"),
            Recovery::Failed {
                code: "UPDATE_DOWNLOAD_FAILED".to_string(),
                message: "нет сети".to_string()
            }
        );
        state.acknowledge(T0 + 2);
        assert_eq!(recover(&state, "1.2.46"), Recovery::Nothing);
        assert_eq!(state.phase, Phase::Idle);
    }

    #[test]
    fn success_is_reported_until_the_application_confirms_it() {
        let mut state = UpdateState::new("1.2.46");
        state.begin("1.2.48", T0).expect("first");
        state.succeed(T0 + 1);
        assert_eq!(
            recover(&state, "1.2.48"),
            Recovery::Installed {
                version: "1.2.48".to_string()
            }
        );
        state.acknowledge(T0 + 2);
        assert_eq!(recover(&state, "1.2.48"), Recovery::Nothing);
    }

    #[test]
    fn the_record_round_trips_through_disk() {
        let dir = std::env::temp_dir().join(format!("bymevpn-update-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut state = UpdateState::new("1.2.46");
        state.begin("1.2.48", T0).expect("first");
        save_at(&dir, &state).expect("save");
        let loaded = load_at(&dir);
        assert_eq!(loaded.phase, Phase::Downloading);
        assert_eq!(loaded.target_version.as_deref(), Some("1.2.48"));
        assert_eq!(loaded.correlation, state.correlation);
        // A corrupt record reads as "nothing in flight" instead of a crash.
        std::fs::write(state_path(&dir), b"{not json").expect("write");
        assert_eq!(load_at(&dir).phase, Phase::Idle);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
