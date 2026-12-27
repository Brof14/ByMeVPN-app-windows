//! The update handoff, exercised through the files the two processes share.
//!
//! These run on the Windows CI runner as part of `cargo test`: they write real
//! request, acknowledgement, confirmation and state files in a temporary
//! directory, exactly as the application and its helper do, and check what a
//! restarted process concludes from them.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use bymevpn::update_state::{
    self, ack_path, confirm_path, load_at, recover, request_path, save_at, Busy, Confirmation,
    HandoffAck, HandoffRequest, Phase, Recovery, UpdateState, STALE_AFTER_SECS,
};
use bymevpn::updater::hash_file;

fn scratch(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("bymevpn-{name}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    dir
}

#[test]
fn a_handoff_request_and_its_acknowledgement_round_trip_through_disk() {
    let dir = scratch("handoff");
    let request = HandoffRequest {
        version: "1.2.48".to_string(),
        previous_version: "1.2.46".to_string(),
        correlation: "c0ffee".to_string(),
        installer: dir
            .join("ByMeVPN_1.2.48_x64-setup.exe")
            .to_string_lossy()
            .to_string(),
        installer_sha256: "a".repeat(64),
        install_dir: r"C:\Program Files\ByMeVPN".to_string(),
        exe: r"C:\Program Files\ByMeVPN\ByMeVPN.exe".to_string(),
        backup_dir: update_state::backup_dir(&dir).to_string_lossy().to_string(),
        update_dir: dir.to_string_lossy().to_string(),
        parent_pid: 4242,
    };
    update_state::write_json(&request_path(&dir), &request).expect("write request");
    let read_back: HandoffRequest =
        update_state::read_json(&request_path(&dir)).expect("request readable");
    assert_eq!(read_back, request, "every field survives the handoff");
    assert_eq!(read_back.correlation, "c0ffee");
}

#[test]
fn an_acknowledgement_carries_the_attempt_it_belongs_to() {
    let dir = scratch("ack");
    let ack = HandoffAck {
        accepted: true,
        helper_pid: std::process::id(),
        correlation: "abc123".to_string(),
    };
    update_state::write_json(&ack_path(&dir), &ack).expect("write ack");
    let read_back: HandoffAck = update_state::read_json(&ack_path(&dir)).expect("ack readable");
    assert!(read_back.accepted);
    assert_eq!(read_back.correlation, "abc123");
    // The acknowledgement belongs to a live process, which is what the
    // application checks before it closes.
    assert_eq!(read_back.helper_pid, std::process::id());
    assert!(bymevpn::process_util::is_alive(read_back.helper_pid));
}

#[test]
fn the_restarted_application_reads_the_outcome_from_the_record() {
    let dir = scratch("recovery");
    let mut state = UpdateState::new("1.2.46");
    state
        .begin("1.2.48", update_state::now_secs())
        .expect("begin");
    state.set_phase(Phase::Installing, update_state::now_secs());
    save_at(&dir, &state).expect("save");
    let loaded = load_at(&dir);
    assert_eq!(
        recover(&loaded, "1.2.48"),
        Recovery::Installed {
            version: "1.2.48".to_string()
        }
    );
    assert_eq!(
        recover(&loaded, "1.2.46"),
        Recovery::Interrupted {
            version: "1.2.46".to_string()
        }
    );
}

#[test]
fn a_second_attempt_is_refused_while_one_is_running() {
    let dir = scratch("busy");
    let mut state = UpdateState::new("1.2.46");
    state
        .begin("1.2.48", update_state::now_secs())
        .expect("begin");
    save_at(&dir, &state).expect("save");
    let mut loaded = load_at(&dir);
    assert_eq!(
        loaded.begin("1.2.48", update_state::now_secs() + 1),
        Err(Busy::Running)
    );
    // A record abandoned long ago is reclaimed: the update is not blocked for
    // ever by a process that died mid-download.
    assert!(loaded
        .begin("1.2.48", update_state::now_secs() + STALE_AFTER_SECS + 1)
        .is_ok());
}

#[test]
fn success_is_only_reported_until_it_is_acknowledged() {
    let dir = scratch("confirmed");
    let mut state = UpdateState::new("1.2.46");
    state
        .begin("1.2.48", update_state::now_secs())
        .expect("begin");
    state.succeed(update_state::now_secs());
    save_at(&dir, &state).expect("save");
    let confirmation = Confirmation {
        correlation: state.correlation.clone(),
        version: "1.2.48".to_string(),
    };
    update_state::write_json(&confirm_path(&dir), &confirmation).expect("write confirmation");
    let read_back: Confirmation =
        update_state::read_json(&confirm_path(&dir)).expect("confirmation readable");
    assert_eq!(read_back.version, "1.2.48");
    assert_eq!(read_back.correlation, state.correlation);
    let mut loaded = load_at(&dir);
    assert_eq!(
        recover(&loaded, "1.2.48"),
        Recovery::Installed {
            version: "1.2.48".to_string()
        }
    );
    loaded.acknowledge(update_state::now_secs());
    assert_eq!(recover(&loaded, "1.2.48"), Recovery::Nothing);
}

#[test]
fn the_installer_digest_is_read_back_from_the_file_on_disk() {
    let dir = scratch("digest");
    let installer = dir.join("ByMeVPN_1.2.48_x64-setup.exe");
    std::fs::write(&installer, b"fake installer bytes").expect("write installer");
    let digest = hash_file(&installer).expect("hash");
    assert_eq!(digest.len(), 64);
    assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
    // A changed file produces a different digest, which is what the helper
    // compares before it runs anything.
    std::fs::write(&installer, b"other bytes").expect("rewrite installer");
    assert_ne!(hash_file(&installer).expect("hash again"), digest);
}
