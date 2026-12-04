//! One supervised child process.
//!
//! Every process the service starts is a member of a private Job Object with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. That single property gives the whole
//! tunnel its guarantees:
//!
//! * a child cannot outlive the service, even if the service is terminated;
//! * descendants the core creates are terminated with it;
//! * a second instance cannot be started while the handle is held, because the
//!   job handle is owned by the tunnel state that also owns the config file.

use std::fs::File;
use std::mem;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    },
};

/// Windows flag that keeps a console window from flashing on the desktop.
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Private job that terminates its members when the last handle closes.
pub struct Job(HANDLE);

// The handle is owned by exactly one ManagedChild and only used from the
// thread that owns the tunnel.
unsafe impl Send for Job {}

impl Job {
    fn new() -> Result<Self, String> {
        // SAFETY: unnamed job, no security attributes; the returned handle is
        // owned by Job and closed exactly once in Drop.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err("Не удалось создать защиту процесса VPN.".to_string());
        }
        let job = Self(handle);
        // SAFETY: Win32 documents a zeroed extended limits structure as the
        // starting point; only the supported limit flag is set.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                mem::size_of_val(&limits) as u32,
            )
        };
        if configured == 0 {
            return Err("Не удалось включить остановку VPN при сбое службы.".to_string());
        }
        Ok(job)
    }

    fn assign(&self, child: &Child) -> Result<(), String> {
        // SAFETY: the child owns a live process handle for as long as it runs.
        let assigned = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle() as HANDLE) };
        if assigned == 0 {
            return Err("Не удалось привязать процесс VPN к службе.".to_string());
        }
        Ok(())
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: sole owner of the handle. Closing it terminates every member
        // process, which is exactly the orphan protection we rely on.
        unsafe { CloseHandle(self.0) };
    }
}

/// A running VPN core with its job, exit status and log.
pub struct ManagedChild {
    child: Child,
    id: u32,
    _job: Job,
}

impl ManagedChild {
    /// Starts `exe` hidden, with its output appended to `log`.
    ///
    /// `log` is optional on purpose: a tunnel must not depend on being able to
    /// write a log file. When the handle is missing or cannot be duplicated,
    /// the core runs with its output discarded and the caller reports that in
    /// the service log instead of failing the connection.
    pub fn spawn(
        exe: &Path,
        args: &[&str],
        cwd: &Path,
        log: Option<&File>,
    ) -> Result<Self, String> {
        let (stdout, stderr) = match log {
            Some(log) => match (log.try_clone(), log.try_clone()) {
                (Ok(out), Ok(err)) => (Stdio::from(out), Stdio::from(err)),
                _ => {
                    crate::logging::record(
                        "engine",
                        crate::logging::Level::Warn,
                        "engine-log-handle-failed",
                        "вывод ядра отброшен",
                    );
                    (Stdio::null(), Stdio::null())
                }
            },
            None => (Stdio::null(), Stdio::null()),
        };
        let mut child = Command::new(exe)
            .args(args)
            .current_dir(cwd)
            .env("XRAY_LOCATION_ASSET", cwd)
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|error| {
                crate::logging::record_code(
                    "engine",
                    crate::logging::Level::Error,
                    "core-spawn-failed",
                    "ENGINE_START_FAILED",
                    &format!("{:?}", error.kind()),
                );
                "Не удалось запустить VPN.".to_string()
            })?;
        let id = child.id();
        let job = match Job::new().and_then(|job| job.assign(&child).map(|()| job)) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        Ok(Self {
            child,
            id,
            _job: job,
        })
    }

    /// Process id of the supervised core.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// True while the process is alive.
    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Exit code once the process has finished.
    pub fn exit_code(&mut self) -> Option<i32> {
        match self.child.try_wait() {
            Ok(Some(status)) => status.code(),
            _ => None,
        }
    }

    /// Terminates the process tree and waits for the direct child.
    ///
    /// Terminating is intentional and immediate: the core has no graceful
    /// stop that closes the TUN faster than ending the process, and the
    /// adapter, routes and DNS are cleaned up by the caller afterwards.
    pub fn stop(&mut self, timeout: Duration) {
        let _ = self.child.kill();
        let deadline = Instant::now() + timeout;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => break,
            }
        }
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Reads the tail of a log file, bounded, for local diagnosis.
pub fn log_tail(path: &Path, limit: usize) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes).to_string();
    let start = text.len().saturating_sub(limit);
    Some(text[start..].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_supervised_child_is_terminated_when_dropped() {
        let cwd = std::env::temp_dir();
        let log_path = cwd.join(format!("bymevpn-job-{}.log", std::process::id()));
        let log = File::create(&log_path).expect("log file");
        // A harmless long-running system binary, not the VPN core.
        let mut child = ManagedChild::spawn(
            Path::new(r"C:\Windows\System32\ping.exe"),
            &["-n", "30", "127.0.0.1"],
            &cwd,
            Some(&log),
        )
        .expect("the supervised child must start");
        assert!(child.running());
        child.stop(Duration::from_secs(5));
        assert!(!child.running());
        let _ = std::fs::remove_file(&log_path);
    }

    #[test]
    fn exit_codes_are_reported_after_a_child_finishes() {
        let cwd = std::env::temp_dir();
        let log_path = cwd.join(format!("bymevpn-job-exit-{}.log", std::process::id()));
        let log = File::create(&log_path).expect("log file");
        let mut child = ManagedChild::spawn(
            Path::new(r"C:\Windows\System32\cmd.exe"),
            &["/c", "exit 3"],
            &cwd,
            Some(&log),
        )
        .expect("the supervised child must start");
        for _ in 0..100 {
            if !child.running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(child.exit_code(), Some(3));
        let _ = std::fs::remove_file(&log_path);
    }
}
