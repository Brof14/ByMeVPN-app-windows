//! In-app updates.
//!
//! One narrow interface: [`check`] says whether a newer published build exists,
//! [`install`] replaces this installation with it. Everything else — GitHub's
//! release shape, asset naming, checksum parsing, silent installer flags — is
//! hidden here so the commands and the UI never see release details.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use sha2::{Digest, Sha256};
use tauri::AppHandle;

/// Public latest release. Only HTTPS is used; the manifest is read with the
/// same TLS stack (Rustls) as the account API.
const RELEASE_API: &str = "https://api.github.com/repos/Brof14/ByMeVPN-app-windows/releases/latest";
/// The installer asset is the one NSIS package published with each release.
const INSTALLER_SUFFIX: &str = "x64-setup.exe";
/// Checksums published beside the installer in the same release.
const CHECKSUMS_NAME: &str = "SHA256SUMS.txt";
/// A Windows installer is far smaller than this; the bound stops a wrong or
/// hostile asset from filling the disk.
const MAX_INSTALLER_BYTES: u64 = 200 * 1024 * 1024;

/// What the UI needs to offer an update. Deliberately small: no URLs, no
/// asset names, nothing the frontend could get wrong.
#[derive(serde::Serialize)]
pub struct UpdateInfo {
    version: String,
    size: u64,
    notes: String,
}

fn http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .https_only(true)
        .user_agent(concat!("ByMeVPN-Windows/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|_| "Не удалось подготовить проверку обновлений.".to_string())
}

/// The latest published release, as GitHub returns it.
async fn latest_release(timeout_secs: u64) -> Result<Value, String> {
    let response = http_client(timeout_secs)?
        .get(RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|_| {
            "Не удалось проверить обновления. Проверьте подключение к интернету.".to_string()
        })?;
    if !response.status().is_success() {
        return Err("Не удалось проверить обновления.".to_string());
    }
    response
        .json()
        .await
        .map_err(|_| "Сервис обновлений вернул неожиданный ответ.".to_string())
}

fn release_version(release: &Value) -> Option<String> {
    let tag = release.get("tag_name")?.as_str()?;
    let version = tag.trim_start_matches('v').trim();
    parse_version(version).map(|_| version.to_string())
}

fn asset_url<'a>(release: &'a Value, matches: impl Fn(&str) -> bool) -> Option<(&'a str, &'a str)> {
    release
        .get("assets")?
        .as_array()?
        .iter()
        .filter_map(|asset| {
            let name = asset.get("name")?.as_str()?;
            let url = asset.get("browser_download_url")?.as_str()?;
            matches(name).then_some((name, url))
        })
        .next()
}

/// Release assets must be served from GitHub's own HTTPS hosts. A release
/// record is trusted only as far as it points back at the publisher, so a
/// redirect to an unexpected host is refused instead of downloaded.
fn trusted_asset_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    parsed.scheme() == "https"
        && matches!(
            parsed.host_str(),
            Some("github.com")
                | Some("objects.githubusercontent.com")
                | Some("release-assets.githubusercontent.com")
        )
}

fn installer_asset(release: &Value) -> Option<(&str, &str)> {
    asset_url(release, |name| {
        name.to_ascii_lowercase().ends_with(INSTALLER_SUFFIX)
    })
}

fn checksums_asset(release: &Value) -> Option<(&str, &str)> {
    asset_url(release, |name| name.eq_ignore_ascii_case(CHECKSUMS_NAME))
}

fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

fn is_newer(candidate: &str, running: &str) -> bool {
    match (parse_version(candidate), parse_version(running)) {
        (Some(new), Some(current)) => new > current,
        _ => false,
    }
}

fn running_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// A newer published build, or `None` when this one is current.
pub async fn check() -> Result<Option<UpdateInfo>, String> {
    let release = latest_release(15).await?;
    let Some(version) = release_version(&release) else {
        return Ok(None);
    };
    if !is_newer(&version, running_version()) {
        return Ok(None);
    }
    let size = installer_asset(&release)
        .and_then(|(name, _)| {
            release
                .get("assets")?
                .as_array()?
                .iter()
                .find(|asset| asset.get("name").and_then(Value::as_str) == Some(name))?
                .get("size")?
                .as_u64()
        })
        .unwrap_or(0);
    let notes = release
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    Ok(Some(UpdateInfo {
        version,
        size,
        notes,
    }))
}

fn expected_digest(checksums: &str, installer_name: &str) -> Option<String> {
    checksums.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let digest = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == installer_name).then(|| digest.to_ascii_lowercase())
    })
}

async fn download(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let response = http_client(120)?.get(url).send().await.map_err(|_| {
        "Не удалось скачать обновление. Проверьте подключение к интернету.".to_string()
    })?;
    if !response.status().is_success() {
        return Err("Не удалось скачать обновление.".to_string());
    }
    if response
        .content_length()
        .is_some_and(|length| length > limit)
    {
        return Err("Обновление оказалось слишком большим и было отменено.".to_string());
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "Не удалось скачать обновление.".to_string())?;
    if bytes.len() as u64 > limit {
        return Err("Обновление оказалось слишком большим и было отменено.".to_string());
    }
    Ok(bytes.to_vec())
}

/// Download the published installer for `version`, verify it against the
/// checksum from the same release, and start the silent install.
///
/// The application exits only after the installer process is running, so the
/// route/DNS cleanup on exit still happens normally.
pub async fn install(app: &AppHandle, version: &str) -> Result<(), String> {
    let release = latest_release(30).await?;
    let published = release_version(&release).ok_or("В обновлении не указана версия.")?;
    if published != version {
        return Err("Опубликовано другое обновление. Попробуйте ещё раз.".to_string());
    }
    let (installer_name, installer_url) =
        installer_asset(&release).ok_or("В обновлении нет установщика Windows.")?;
    let (_, checksums_url) =
        checksums_asset(&release).ok_or("В обновлении нет контрольной суммы.")?;
    if !trusted_asset_url(installer_url) || !trusted_asset_url(checksums_url) {
        return Err("Обновление получено не от ByMeVPN и было отменено.".to_string());
    }

    let checksums = download(checksums_url, 1024 * 1024).await?;
    let checksums = String::from_utf8_lossy(&checksums);
    let expected = expected_digest(&checksums, installer_name)
        .ok_or("В обновлении нет контрольной суммы для установщика.")?;

    let bytes = download(installer_url, MAX_INSTALLER_BYTES).await?;
    let actual = format!("{:x}", Sha256::digest(&bytes));
    if actual != expected {
        return Err("Обновление скачалось с ошибкой и было отменено.".to_string());
    }

    let path: PathBuf = std::env::temp_dir().join(format!("ByMeVPN-{version}-setup.exe"));
    std::fs::write(&path, &bytes)
        .map_err(|_| "Не удалось сохранить обновление на диск.".to_string())?;

    // NSIS packages run unattended with /S; the installer closes the running
    // application itself, so exit right after the process starts.
    std::process::Command::new(&path)
        .arg("/S")
        .spawn()
        .map_err(|_| "Не удалось запустить установку обновления.".to_string())?;
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn update_check() -> Result<Option<UpdateInfo>, String> {
    check().await
}

#[tauri::command]
pub async fn update_install(app: AppHandle, version: String) -> Result<(), String> {
    install(&app, &version).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_not_by_string() {
        assert!(is_newer("1.2.36", "1.2.35"));
        assert!(is_newer("1.10.0", "1.9.9"));
        assert!(!is_newer("1.2.35", "1.2.35"));
        assert!(!is_newer("1.2.34", "1.2.35"));
        assert!(!is_newer("nightly", "1.2.35"));
    }

    #[test]
    fn updates_are_only_downloaded_from_github_https_hosts() {
        assert!(trusted_asset_url(
            "https://github.com/Brof14/ByMeVPN-app-windows/releases/download/v1/x.exe"
        ));
        assert!(trusted_asset_url(
            "https://objects.githubusercontent.com/github-production-release-asset/x"
        ));
        assert!(trusted_asset_url(
            "https://release-assets.githubusercontent.com/x"
        ));
        assert!(!trusted_asset_url("http://github.com/x.exe"));
        assert!(!trusted_asset_url("https://example.invalid/x.exe"));
        assert!(!trusted_asset_url("https://github.com.evil.invalid/x.exe"));
        assert!(!trusted_asset_url("not a url"));
    }

    #[test]
    fn checksum_lines_are_matched_by_exact_file_name() {
        let sums = "\
aaaa1111  ByMeVPN_1.2.36_x64-setup.exe
bbbb2222  ByMeVPN_1.2.36_x64-setup.exe.nsis.zip
";
        assert_eq!(
            expected_digest(sums, "ByMeVPN_1.2.36_x64-setup.exe").as_deref(),
            Some("aaaa1111")
        );
        assert_eq!(expected_digest(sums, "missing.exe"), None);
    }

    #[test]
    fn the_windows_installer_and_checksums_are_picked_from_a_release() {
        let release: Value = serde_json::json!({
            "tag_name": "v1.2.36",
            "body": "Заметки",
            "assets": [
                {"name": "ByMeVPN_1.2.36_x64-setup.exe", "browser_download_url": "https://example.invalid/setup.exe", "size": 123},
                {"name": "SHA256SUMS.txt", "browser_download_url": "https://example.invalid/SHA256SUMS.txt"}
            ]
        });
        assert_eq!(release_version(&release).as_deref(), Some("1.2.36"));
        assert_eq!(
            installer_asset(&release).map(|(_, url)| url),
            Some("https://example.invalid/setup.exe")
        );
        assert!(checksums_asset(&release).is_some());
    }
}
