//! Live check of the published update, run on the Windows runner only.
//!
//! It is the exact path the application uses — metadata, checksum file, the
//! redirected CDN download, the digest of the bytes on disk — so a release that
//! the app could not fetch fails this test instead of the user's update.
//!
//! Enable with `BYMEVPN_LIVE_UPDATE=1`; the report path comes from
//! `BYMEVPN_LIVE_REPORT` (default `update-live-report.json` in the workdir).

use bymevpn::updater::{published_digest, UpdateClient};
use sha2::{Digest, Sha256};

#[tokio::test(flavor = "multi_thread")]
async fn the_published_release_can_be_downloaded_and_verified() {
    if std::env::var("BYMEVPN_LIVE_UPDATE").is_err() {
        eprintln!("BYMEVPN_LIVE_UPDATE is unset: live update check skipped.");
        return;
    }

    let client = UpdateClient::new().expect("http client");
    let meta = client
        .release_metadata()
        .await
        .expect("the newest published release is readable");

    assert!(
        meta.installer_name.ends_with("x64-setup.exe"),
        "unexpected installer asset: {}",
        meta.installer_name
    );
    assert!(
        meta.installer_size > 5_000_000,
        "installer looks truncated: {} bytes",
        meta.installer_size
    );

    let checksums = client
        .fetch_text(&meta.checksums_url, 64 * 1024)
        .await
        .expect("checksum file is downloadable");
    let expected = published_digest(&checksums, &meta.installer_name)
        .expect("the checksum file names the published installer");

    let target = std::env::temp_dir()
        .join("ByMeVPN-live-update")
        .join(&meta.installer_name);
    let written = client
        .download_to_file(&meta.installer_url, &target, 200 * 1024 * 1024)
        .await
        .expect("installer downloads through the production download path");

    assert_eq!(written, meta.installer_size);

    let bytes = std::fs::read(&target).expect("installer readable");
    let actual = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(actual, expected, "downloaded installer digest mismatch");

    let report = serde_json::json!({
        "version": meta.version,
        "installer": meta.installer_name,
        "installer_url": meta.installer_url,
        "bytes": written,
        "sha256": actual,
        "checksum_entry": expected,
        "verified": actual == expected,
    });
    let path = std::env::var("BYMEVPN_LIVE_REPORT")
        .unwrap_or_else(|_| "update-live-report.json".to_string());
    let _ = std::fs::write(&path, serde_json::to_string_pretty(&report).expect("json"));
    eprintln!("live update check: {}", report);
    let _ = std::fs::remove_file(&target);
}
