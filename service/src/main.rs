//! Command line of the ByMeVPN service binary.
//!
//! Started by the Service Control Manager with no arguments (the normal
//! case), or by the installer and CI with an explicit action.

#[cfg(windows)]
fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let code = run(&arguments);
    std::process::exit(code);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Служба ByMeVPN работает только в Windows.");
    std::process::exit(1);
}

#[cfg(windows)]
fn run(arguments: &[String]) -> i32 {
    let action = arguments.first().map(String::as_str);
    match action {
        // No arguments: the SCM started us.
        None | Some("--service") => match bymevpn_service::host::run() {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("service dispatcher failed: {error}");
                1
            }
        },
        Some("--install") => {
            let client = value_after(arguments, "--client");
            let engine = value_after(arguments, "--engine");
            match bymevpn_service::host::install(client, engine) {
                Ok(()) => {
                    println!("service installed");
                    0
                }
                Err(message) => {
                    eprintln!("{message}");
                    1
                }
            }
        }
        Some("--uninstall") => match bymevpn_service::host::uninstall() {
            Ok(()) => {
                println!("service uninstalled");
                0
            }
            Err(message) => {
                eprintln!("{message}");
                1
            }
        },
        Some("--purge") => {
            bymevpn_service::host::purge_filters();
            println!("filters purged");
            0
        }
        Some("--wfp-selftest") => report(bymevpn_service::host::wfp_selftest()),
        Some("--tunnel-selftest") => report(bymevpn_service::host::tunnel_selftest()),
        Some("--ipc-selftest") => report(bymevpn_service::host::ipc_selftest()),
        Some("--repair") => {
            let client = value_after(arguments, "--client");
            let engine = value_after(arguments, "--engine");
            match bymevpn_service::host::repair(client, engine) {
                Ok(line) => {
                    println!("{line}");
                    0
                }
                Err(message) => {
                    eprintln!("{message}");
                    1
                }
            }
        }
        // Machine-readable installation state, used by the updater and by
        // support to answer "is this installation complete?" without guessing.
        Some("--state") => {
            let state = serde_json::json!({
                "version": bymevpn_service::VERSION,
                "protocol": bymevpn_service::protocol::PROTOCOL_VERSION,
                "installed": bymevpn_service::host::service_installed(),
                "running": bymevpn_service::host::service_state_running(),
                "engine_ready": bymevpn_service::tunnel::install::engine_ready(),
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&state).unwrap_or_default()
            );
            0
        }
        Some("--logs") => {
            let view = bymevpn_service::logging::tail(64 * 1024);
            print!("{}", view.text);
            if view.truncated {
                eprintln!("(журнал сокращён)");
            }
            0
        }
        Some("--status") => match bymevpn_service::host::ipc_status() {
            Ok(status) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&status).unwrap_or_default()
                );
                0
            }
            Err(message) => {
                eprintln!("{message}");
                1
            }
        },
        Some("--filters") => match bymevpn_service::host::filter_count() {
            Ok((own, all)) => {
                println!("own={own} all={all}");
                0
            }
            Err(message) => {
                eprintln!("{message}");
                1
            }
        },
        Some("--version") => {
            println!("{}", bymevpn_service::VERSION);
            0
        }
        Some(other) => {
            if other.starts_with("--") {
                eprintln!("unknown action {other}");
                2
            } else {
                eprintln!("this binary is started by Windows, not by hand");
                2
            }
        }
    }
}

#[cfg(windows)]
fn value_after(arguments: &[String], flag: &str) -> Option<std::path::PathBuf> {
    arguments
        .iter()
        .position(|argument| argument == flag)
        .and_then(|index| arguments.get(index + 1))
        .map(std::path::PathBuf::from)
}

#[cfg(windows)]
fn report(result: Result<Vec<String>, String>) -> i32 {
    match result {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            0
        }
        Err(message) => {
            eprintln!("failed: {message}");
            1
        }
    }
}
