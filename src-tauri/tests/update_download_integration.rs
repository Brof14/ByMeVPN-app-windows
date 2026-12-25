//! Download-path integration tests against a real HTTP server.
//!
//! These exercise the code that actually ships: the same redirect validation,
//! streaming, size budget, retry and cleanup logic the application uses. Only
//! the host allowlist is relaxed to loopback, through `UpdateClient::for_tests`.

use std::path::PathBuf;
use std::time::Duration;

use bymevpn::updater::{published_digest, Stage, UpdateClient};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// A throwaway HTTP server that answers the next requests with fixed bytes.
struct TestServer {
    origin: String,
    handle: tokio::task::JoinHandle<()>,
}

impl TestServer {
    async fn start(responses: Vec<Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let handle = tokio::spawn(async move {
            for response in responses {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut scratch = vec![0u8; 8192];
                let _ =
                    tokio::time::timeout(Duration::from_secs(5), socket.read(&mut scratch)).await;
                let _ = socket.write_all(&response).await;
                let _ = socket.shutdown().await;
            }
        });
        Self {
            origin: format!("http://{address}"),
            handle,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.origin, path)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {status}\r\n").into_bytes();
    for (name, value) in headers {
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out.extend_from_slice(body);
    out
}

fn declared_length_response(declared: usize, body: &[u8]) -> Vec<u8> {
    let mut out = b"HTTP/1.1 200 OK\r\n".to_vec();
    out.extend_from_slice(format!("Content-Length: {declared}\r\n").as_bytes());
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out.extend_from_slice(body);
    out
}

fn temporary_target(name: &str) -> PathBuf {
    let directory =
        std::env::temp_dir().join(format!("bymevpn-update-test-{}", std::process::id()));
    std::fs::create_dir_all(&directory).expect("temp dir");
    directory.join(name)
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_published_installer_is_streamed_to_disk_and_hashes_correctly() {
    let payload = b"nsis installer body".repeat(512);
    let server = TestServer::start(vec![response("200 OK", &[], &payload)]).await;
    let client = UpdateClient::for_tests().expect("client");
    let target = temporary_target("installer-ok.exe");

    let written = client
        .download_to_file(&server.url("/installer.exe"), &target, 10 * 1024 * 1024)
        .await
        .expect("download");

    assert_eq!(written, payload.len() as u64);
    assert_eq!(std::fs::read(&target).expect("read"), payload);
    assert!(!PathBuf::from(format!("{}.part", target.display())).exists());
    let _ = std::fs::remove_file(&target);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checksum_file_is_read_as_text() {
    let server = TestServer::start(vec![response("200 OK", &[], b"abc  file.exe\n")]).await;
    let client = UpdateClient::for_tests().expect("client");
    let text = client
        .fetch_text(&server.url("/SHA256SUMS.txt"), 4096)
        .await
        .expect("fetch");
    assert!(text.contains("file.exe"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_publisher_redirect_to_another_loopback_host_is_followed() {
    let payload = b"redirected body".to_vec();
    let store = TestServer::start(vec![response("200 OK", &[], &payload)]).await;
    let store_url = store.url("/installer.exe");
    let front = TestServer::start(vec![response(
        "302 Found",
        &[("Location", store_url.as_str())],
        b"",
    )])
    .await;

    let client = UpdateClient::for_tests().expect("client");
    let target = temporary_target("installer-redirect.exe");
    let written = client
        .download_to_file(&front.url("/download"), &target, 1024 * 1024)
        .await
        .expect("download");
    assert_eq!(written, payload.len() as u64);
    let _ = std::fs::remove_file(&target);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_away_from_the_publisher_is_refused() {
    let server = TestServer::start(vec![response(
        "302 Found",
        &[("Location", "https://cdn.attacker.invalid/installer.exe")],
        b"",
    )])
    .await;
    let client = UpdateClient::for_tests().expect("client");
    let error = client
        .download_to_file(
            &server.url("/installer.exe"),
            &temporary_target("installer-untrusted.exe"),
            1024 * 1024,
        )
        .await
        .expect_err("must refuse");
    assert_eq!(error.stage, Stage::UntrustedHost);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_downgrade_to_plain_http_is_refused() {
    let server = TestServer::start(vec![response(
        "302 Found",
        &[("Location", "http://mirror.invalid/installer.exe")],
        b"",
    )])
    .await;
    let client = UpdateClient::for_tests().expect("client");
    let error = client
        .download_to_file(
            &server.url("/installer.exe"),
            &temporary_target("installer-downgrade.exe"),
            1024 * 1024,
        )
        .await
        .expect_err("must refuse");
    assert_eq!(error.stage, Stage::UntrustedHost);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_loop_stops_after_the_hop_limit() {
    let location = "/again".to_string();
    let responses = (0..8)
        .map(|_| response("302 Found", &[("Location", location.as_str())], b""))
        .collect();
    let server = TestServer::start(responses).await;
    let client = UpdateClient::for_tests().expect("client");
    let error = client
        .download_to_file(
            &server.url("/loop"),
            &temporary_target("installer-loop.exe"),
            1024 * 1024,
        )
        .await
        .expect_err("must refuse");
    assert_eq!(error.stage, Stage::TooManyRedirects);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_status_is_reported_and_never_written() {
    let responses = (0..4)
        .map(|_| response("503 Service Unavailable", &[], b"no"))
        .collect();
    let server = TestServer::start(responses).await;
    let client = UpdateClient::for_tests().expect("client");
    let target = temporary_target("installer-503.exe");
    let error = client
        .download_to_file(&server.url("/installer.exe"), &target, 1024 * 1024)
        .await
        .expect_err("must fail");
    assert_eq!(error.stage, Stage::HttpStatus);
    assert!(!target.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_larger_than_the_declared_budget_is_refused_before_writing() {
    let server = TestServer::start(vec![declared_length_response(50 * 1024 * 1024, b"")]).await;
    let client = UpdateClient::for_tests().expect("client");
    let target = temporary_target("installer-large.exe");
    let error = client
        .download_to_file(&server.url("/installer.exe"), &target, 1024 * 1024)
        .await
        .expect_err("must refuse");
    assert_eq!(error.stage, Stage::TooLarge);
    assert!(!target.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_body_that_exceeds_the_budget_while_streaming_is_refused() {
    let payload = vec![7u8; 512 * 1024];
    let responses = (0..4).map(|_| response("200 OK", &[], &payload)).collect();
    let server = TestServer::start(responses).await;
    let client = UpdateClient::for_tests().expect("client");
    let target = temporary_target("installer-stream-large.exe");
    let error = client
        .download_to_file(&server.url("/installer.exe"), &target, 256 * 1024)
        .await
        .expect_err("must refuse");
    assert_eq!(error.stage, Stage::TooLarge);
    assert!(!target.exists());
}

#[tokio::test(start_paused = true)]
async fn a_slow_but_progressing_body_is_accepted() {
    // A 16 MB installer on a 1 Mbit/s link takes 130 seconds. The download must
    // not be abandoned for being slow, only for standing still.
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let origin = format!("http://{}", listener.local_addr().expect("address"));
    let payload: Vec<u8> = (0..8).flat_map(|_| vec![9u8; 4096]).collect();
    let expected: Vec<u8> = payload.clone();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept");
        let mut scratch = vec![0u8; 8192];
        let _ = socket.read(&mut scratch).await;
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            payload.len()
        );
        let _ = socket.write_all(header.as_bytes()).await;
        for chunk in payload.chunks(4096) {
            let _ = socket.write_all(chunk).await;
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_millis(150)).await;
        }
        let _ = socket.shutdown().await;
    });

    let client = UpdateClient::for_tests().expect("client");
    let target = temporary_target("installer-slow.exe");
    let written = client
        .download_to_file(&format!("{origin}/installer.exe"), &target, 1024 * 1024)
        .await
        .expect("a slow body is not a failure");
    assert_eq!(written, expected.len() as u64);
    assert_eq!(std::fs::read(&target).expect("read"), expected);
    server.await.expect("server");
    let _ = std::fs::remove_file(&target);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_transfer_is_retried_and_completes() {
    let payload = b"complete installer body".repeat(1024);
    let responses = vec![
        declared_length_response(payload.len(), &payload[..1024]),
        response("200 OK", &[], &payload),
    ];
    let server = TestServer::start(responses).await;
    let client = UpdateClient::for_tests().expect("client");
    let target = temporary_target("installer-retried.exe");
    let written = client
        .download_to_file(&server.url("/installer.exe"), &target, 10 * 1024 * 1024)
        .await
        .expect("the retry completes the download");
    assert_eq!(written, payload.len() as u64);
    assert_eq!(std::fs::read(&target).expect("read"), payload);
    let _ = std::fs::remove_file(&target);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_body_is_not_mistaken_for_a_complete_installer() {
    let responses = (0..4)
        .map(|_| declared_length_response(4096, b"only ten b"))
        .collect();
    let server = TestServer::start(responses).await;
    let client = UpdateClient::for_tests().expect("client");
    let target = temporary_target("installer-short.exe");
    let error = client
        .download_to_file(&server.url("/installer.exe"), &target, 1024 * 1024)
        .await
        .expect_err("must fail");
    assert_eq!(error.stage, Stage::Truncated);
    assert!(!target.exists());
    // An interrupted attempt must not leave a resumable fragment behind.
    assert!(!PathBuf::from(format!("{}.part", target.display())).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_downloaded_file_that_does_not_match_the_published_digest_is_detected() {
    let payload = b"tampered installer".to_vec();
    let server = TestServer::start(vec![response("200 OK", &[], &payload)]).await;
    let client = UpdateClient::for_tests().expect("client");
    let target = temporary_target("installer-tampered.exe");
    client
        .download_to_file(&server.url("/installer.exe"), &target, 1024 * 1024)
        .await
        .expect("download");

    let sums = format!(
        "{}  ByMeVPN_1.2.40_x64-setup.exe\n",
        digest(b"the real build")
    );
    let expected = published_digest(&sums, "ByMeVPN_1.2.40_x64-setup.exe").expect("published");
    let actual = digest(&std::fs::read(&target).expect("read"));
    assert_ne!(actual, expected);
    let _ = std::fs::remove_file(&target);
}
