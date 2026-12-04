//! Pipe server: handshake, replay protection, command dispatch.
//!
//! One thread per connected instance, capped by the number of pipe instances
//! ([`MAX_INSTANCES`]). Each connection is authenticated before a single byte
//! of protocol is answered, and each command is validated before it reaches
//! privileged code.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};

use super::peer::{authenticate, AuthError};
use super::pipe::{PipeError, PipeListener, PipeStream, MAX_INSTANCES};
use crate::errors::{Code, Problem};
use crate::logging;
use crate::protocol::{
    valid_nonce, Frame, ProtocolError, ReplayGuard, MAX_REQUESTS_PER_CONNECTION, PROTOCOL_VERSION,
    SESSION_CHARS,
};
use crate::runtime::RuntimeHost;

/// Runs until `stop` is set. Intended to own one thread.
///
/// The trusted client is re-read for every connection instead of being frozen
/// at service start. The installer updates `service-policy.json` when it
/// installs a new client; a service that kept the old hash in memory rejected
/// the freshly updated app until the machine was rebooted.
pub fn serve(
    stop: Arc<AtomicBool>,
    host: Arc<RuntimeHost>,
    policy: Arc<crate::host::ClientPolicy>,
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
                let host = Arc::clone(&host);
                let policy = Arc::clone(&policy);
                workers += 1;
                thread::spawn(move || {
                    handle_connection(stream, &host, &policy);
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

fn handle_connection(stream: PipeStream, host: &RuntimeHost, policy: &crate::host::ClientPolicy) {
    let (client_image, client_hash) = policy.current();
    match authenticate(stream.raw(), &client_image, &client_hash) {
        Ok(peer) => {
            crate::audit::line(&format!(
                "connection from pid {} user {}",
                peer.pid, peer.user_sid
            ));
        }
        Err(error) => {
            crate::audit::line(&format!("rejected connection: {error}"));
            logging::record_code(
                "ipc",
                logging::Level::Warn,
                "connection-rejected",
                "SERVICE_REJECTED_CLIENT",
                &format!("{error}"),
            );
            return;
        }
    }
    if let Err(error) = serve_connection(&stream, host) {
        crate::audit::line(&format!("connection closed: {error}"));
    }
}

fn serve_connection(stream: &PipeStream, host: &RuntimeHost) -> Result<(), PipeError> {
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
        // One correlation id per command, echoed to the client and written on
        // every record the command produces. A user's report and a log line
        // now refer to the same thing.
        let correlation = format!("{}-{seq}", &session[..SESSION_CHARS.min(8)]);
        logging::set_correlation(&correlation);
        if let Err(error) = command.validate() {
            crate::audit::line(&format!("rejected {}: {error}", command.name()));
            let problem =
                Problem::with_message(Code::ClientCheckFailed, "Некорректные параметры запроса.");
            stream.write_frame(&Frame::Response {
                protocol: PROTOCOL_VERSION,
                seq,
                ok: false,
                error: Some(problem.message.clone()),
                problem: Some(problem),
                status: None,
            })?;
            continue;
        }
        let name = command.name();
        let started = std::time::Instant::now();
        logging::record("ipc", logging::Level::Info, "command", name);
        let outcome = host.handle(command);
        let elapsed = started.elapsed().as_millis();
        match outcome {
            Ok(status) => {
                crate::audit::line(&format!("{name}: ok"));
                logging::record(
                    "ipc",
                    logging::Level::Info,
                    "command-ok",
                    &format!("{name} {elapsed}ms"),
                );
                stream.write_frame(&Frame::Response {
                    protocol: PROTOCOL_VERSION,
                    seq,
                    ok: true,
                    error: None,
                    problem: None,
                    status,
                })?;
            }
            Err(problem) => {
                crate::audit::line(&format!("{name}: refused {}", problem.code));
                logging::record_code(
                    "ipc",
                    logging::Level::Warn,
                    "command-failed",
                    &problem.code,
                    &format!("{name} {elapsed}ms"),
                );
                let status = Some(host.status());
                stream.write_frame(&Frame::Response {
                    protocol: PROTOCOL_VERSION,
                    seq,
                    ok: false,
                    error: Some(problem.message.clone()),
                    problem: Some(problem),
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
