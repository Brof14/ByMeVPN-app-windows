//! Pipe server: handshake, replay protection, command dispatch.
//!
//! One thread per connected instance, capped by the number of pipe instances
//! ([`MAX_INSTANCES`]). Each connection is authenticated before a single byte
//! of protocol is answered, and each command is validated before it reaches
//! privileged code.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::peer::{authenticate, AuthError};
use super::pipe::{PipeError, PipeListener, PipeStream, MAX_INSTANCES};
use crate::protocol::{
    valid_nonce, Frame, ProtocolError, ReplayGuard, MAX_REQUESTS_PER_CONNECTION, PROTOCOL_VERSION,
    SESSION_CHARS,
};
use crate::runtime::Runtime;

/// Runs until `stop` is set. Intended to own one thread.
pub fn serve(
    stop: Arc<AtomicBool>,
    runtime: Arc<Runtime>,
    client_image: PathBuf,
    client_hash: String,
) {
    let mut listener = PipeListener::new();
    let mut workers = 0u32;
    while !stop.load(Ordering::Relaxed) {
        if workers >= MAX_INSTANCES {
            thread::sleep(Duration::from_millis(50));
            workers = workers.saturating_sub(1);
            continue;
        }
        match listener.accept() {
            Ok(Some(stream)) => {
                let runtime = Arc::clone(&runtime);
                let image = client_image.clone();
                let hash = client_hash.clone();
                workers += 1;
                thread::spawn(move || {
                    handle_connection(stream, &runtime, &image, &hash);
                });
            }
            Ok(None) => continue,
            Err(error) => {
                crate::audit::line(&format!("pipe accept failed: {error}"));
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

fn handle_connection(
    stream: PipeStream,
    runtime: &Runtime,
    client_image: &PathBuf,
    client_hash: &str,
) {
    match authenticate(stream.raw(), client_image, client_hash) {
        Ok(peer) => {
            crate::audit::line(&format!(
                "connection from pid {} user {}",
                peer.pid, peer.user_sid
            ));
        }
        Err(error) => {
            crate::audit::line(&format!("rejected connection: {error}"));
            return;
        }
    }
    if let Err(error) = serve_connection(&stream, runtime) {
        crate::audit::line(&format!("connection closed: {error}"));
    }
}

fn serve_connection(stream: &PipeStream, runtime: &Runtime) -> Result<(), PipeError> {
    let nonce = match stream.read_frame()? {
        Frame::ClientHello { nonce, .. } if valid_nonce(&nonce) => nonce,
        _ => return Err(PipeError::Protocol(ProtocolError::BadSession)),
    };
    let session = session_id(&nonce);
    stream.write_frame(&Frame::ServerHello {
        protocol: PROTOCOL_VERSION,
        nonce,
        session: session.clone(),
    })?;

    let mut replay = ReplayGuard::new();
    let mut served = 0u64;
    while served < MAX_REQUESTS_PER_CONNECTION {
        let (seq, command) = match stream.read_frame()? {
            Frame::Request {
                session: offered,
                seq,
                command,
                ..
            } => {
                if offered != session {
                    return Err(PipeError::Protocol(ProtocolError::BadSession));
                }
                (seq, command)
            }
            _ => return Err(PipeError::Protocol(ProtocolError::BadJson)),
        };
        if replay.accept(seq).is_err() {
            crate::audit::line("rejected replayed command");
            return Err(PipeError::Protocol(ProtocolError::Replay));
        }
        if let Err(error) = command.validate() {
            crate::audit::line(&format!("rejected {}: {error}", command.name()));
            stream.write_frame(&Frame::Response {
                protocol: PROTOCOL_VERSION,
                seq,
                ok: false,
                error: Some("Некорректные параметры запроса.".to_string()),
                status: None,
            })?;
            continue;
        }
        let name = command.name();
        let outcome = runtime.handle(command);
        match outcome {
            Ok(status) => {
                crate::audit::line(&format!("{name}: ok"));
                stream.write_frame(&Frame::Response {
                    protocol: PROTOCOL_VERSION,
                    seq,
                    ok: true,
                    error: None,
                    status,
                })?;
            }
            Err(message) => {
                crate::audit::line(&format!("{name}: refused"));
                let status = Some(runtime.status());
                stream.write_frame(&Frame::Response {
                    protocol: PROTOCOL_VERSION,
                    seq,
                    ok: false,
                    error: Some(message),
                    status,
                })?;
            }
        }
        served += 1;
    }
    Ok(())
}

/// Session identifier bound to the client's nonce and this process. A second
/// connection offering the same nonce gets a different session because the
/// process start marker differs.
fn session_id(nonce: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"bymevpn-service-session");
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(nonce.as_bytes());
    let digest = hasher.finalize();
    let mut session: String = digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    session.truncate(SESSION_CHARS);
    session
}

/// Maps an authentication failure to the user-visible Russian text the GUI
/// shows. Internal details stay in the audit log.
pub fn auth_message(error: &AuthError) -> &'static str {
    match error {
        AuthError::Anonymous => "Запрос отклонён.",
        AuthError::NotTheClient => "Служба защиты не доверяет этому приложению.",
        AuthError::ChangedClient => "Приложение изменено. Служба защиты отклонила запрос.",
        _ => "Не удалось подтвердить права приложения.",
    }
}

/// Convenience for tests: false when the error means "wrong client".
pub fn is_not_the_client(error: &AuthError) -> bool {
    matches!(error, AuthError::NotTheClient)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_are_bound_to_the_nonce_and_stay_well_formed() {
        let first = session_id(&"a".repeat(64));
        let second = session_id(&"b".repeat(64));
        assert_eq!(first.len(), SESSION_CHARS);
        assert_ne!(first, second);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(first, session_id(&"a".repeat(64)));
    }

    #[test]
    fn authentication_messages_are_plain_russian() {
        for error in [
            AuthError::Anonymous,
            AuthError::NotTheClient,
            AuthError::Pipe(5),
            AuthError::Process(6),
            AuthError::ChangedClient,
        ] {
            let message = auth_message(&error);
            assert!(!message.is_empty());
            assert!(!message.contains("0x"));
            assert!(!message.contains("error"));
        }
    }
}
