//! Client side of the pipe protocol, shared by the desktop client and the
//! integration tests so both speak exactly the same messages.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::pipe::{connect_client, PipeError, PipeStream};
use crate::errors::{Code, Problem};
use crate::logging::LogView;
use crate::protocol::{valid_nonce, Command, Frame, StatusReport, PROTOCOL_VERSION, SESSION_CHARS};

/// A connected, handshaken service client.
pub struct ServiceClient {
    stream: PipeStream,
    session: String,
    seq: u64,
}

#[derive(Debug)]
pub enum ClientError {
    Pipe(PipeError),
    /// The service answered with a structured failure.
    Failed(Problem),
    BadHandshake,
}

impl ClientError {
    /// The structured failure, if this error has one.
    pub fn problem(&self) -> Option<&Problem> {
        match self {
            ClientError::Failed(problem) => Some(problem),
            _ => None,
        }
    }

    /// The transport failure as a problem, so every caller has one shape.
    pub fn into_problem(self) -> Problem {
        match self {
            ClientError::Failed(problem) => problem,
            ClientError::BadHandshake => Problem::new(Code::IpcProtocolMismatch),
            ClientError::Pipe(error) => match error {
                PipeError::Timeout | PipeError::Closed => Problem::new(Code::IpcTimeout),
                PipeError::Io(code) if code == 2 => Problem::new(Code::IpcUnavailable),
                PipeError::Io(_) => Problem::new(Code::IpcUnavailable),
                PipeError::Protocol(_) => Problem::new(Code::IpcProtocolMismatch),
            },
        }
    }
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Pipe(error) => write!(f, "{error}"),
            ClientError::Failed(problem) => write!(f, "{problem}"),
            ClientError::BadHandshake => write!(f, "service handshake failed"),
        }
    }
}

impl From<PipeError> for ClientError {
    fn from(error: PipeError) -> Self {
        ClientError::Pipe(error)
    }
}

impl ServiceClient {
    /// Connects, offers a fresh nonce and completes the handshake.
    pub fn connect() -> Result<Self, ClientError> {
        let stream = connect_client()?;
        let nonce = fresh_nonce();
        stream.write_frame(&Frame::ClientHello {
            protocol: PROTOCOL_VERSION,
            nonce: nonce.clone(),
        })?;
        match stream.read_frame()? {
            Frame::ServerHello {
                protocol,
                nonce: echoed,
                session,
            } => {
                if protocol != PROTOCOL_VERSION || echoed != nonce || session.len() != SESSION_CHARS
                {
                    return Err(ClientError::BadHandshake);
                }
                Ok(Self {
                    stream,
                    session,
                    seq: 0,
                })
            }
            _ => Err(ClientError::BadHandshake),
        }
    }

    /// Sends one typed command and returns the status the service reported.
    pub fn call(&mut self, command: Command) -> Result<Option<StatusReport>, ClientError> {
        self.seq += 1;
        let seq = self.seq;
        self.stream.write_frame(&Frame::Request {
            protocol: PROTOCOL_VERSION,
            session: self.session.clone(),
            seq,
            command,
        })?;
        match self.stream.read_frame()? {
            Frame::Response {
                seq: echoed,
                ok,
                error,
                problem,
                status,
                ..
            } => {
                if echoed != seq {
                    return Err(ClientError::BadHandshake);
                }
                if !ok {
                    let problem = problem.unwrap_or_else(|| {
                        Problem::with_message(
                            Code::Internal,
                            error.unwrap_or_else(|| "Операция отклонена.".to_string()),
                        )
                    });
                    return Err(ClientError::Failed(problem));
                }
                Ok(status)
            }
            _ => Err(ClientError::BadHandshake),
        }
    }

    /// Reads the real service state.
    pub fn status(&mut self) -> Result<StatusReport, ClientError> {
        self.call(Command::Status)?.ok_or(ClientError::BadHandshake)
    }

    /// Reads a bounded, redacted tail of the service's own log.
    pub fn logs(&mut self, max_bytes: u32) -> Result<LogView, ClientError> {
        self.call(Command::Logs { max_bytes })?
            .and_then(|status| status.logs)
            .ok_or(ClientError::BadHandshake)
    }
}

/// 32 random-looking bytes derived from process and clock state. The value
/// only has to be unique per connection; authenticity comes from the pipe
/// ACL and the caller check, and replay is stopped by the session plus the
/// monotonic sequence number.
fn fresh_nonce() -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"bymevpn-service-nonce");
    hasher.update(std::process::id().to_le_bytes());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    hasher.update(now.as_nanos().to_le_bytes());
    let local = 0u8;
    hasher.update((&local as *const u8 as usize).to_le_bytes());
    let digest = hasher.finalize();
    let nonce: String = digest[..32]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    debug_assert!(valid_nonce(&nonce));
    nonce
}

/// True when the client binary at `path` is the one the service was installed
/// with. Used by the installer/self-test to fail early with a clear message.
pub fn client_path_matches(path: &Path, installed: &Path) -> bool {
    super::peer::same_path(&path.to_string_lossy(), installed)
}
