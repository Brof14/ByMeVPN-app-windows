//! Integrity checks for every binary the service is willing to execute.
//!
//! Two properties matter and both are checked here, never in the client:
//!
//! * the VPN core and the TUN library are the pinned official builds;
//! * the desktop client that may talk to the service is the exact image the
//!   installer recorded, so an unprivileged process cannot replace
//!   `ByMeVPN.exe` and inherit the service's privileges.
//!
//! Nothing in this module launches a process or trusts a caller-supplied path.

use std::fs::OpenOptions;
use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::pins::{
    GEOIP_FILE, GEOIP_SHA256, GEOSITE_FILE, GEOSITE_SHA256, MIN_DATA_BYTES, WINTUN_FILE,
    WINTUN_SHA256, XRAY_FILE, XRAY_SHA256,
};

/// Read-only, no write sharing: a file another process is rewriting cannot be
/// swapped between the hash and the launch.
const FILE_SHARE_READ: u32 = 0x0000_0001;

/// Lowercase hex SHA-256 of a file.
pub fn hash_file(path: &Path) -> Result<String, String> {
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|_| "Не найден проверенный компонент VPN.".to_string())?;
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 65_536];
    loop {
        let count = file
            .read(&mut buffer)
            .map_err(|_| "Не удалось проверить компонент VPN.".to_string())?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

/// True when both engine binaries exist with their pinned hashes and the
/// routing databases the core needs are present beside them.
///
/// The databases are not hash-pinned, but they are not optional either: the
/// generated configuration names `geoip:*` and `geosite:*`, so a directory
/// without them makes the core refuse to load any configuration at all. That
/// used to surface as "this server does not fit" for every server.
pub fn verify_engine_dir(directory: &Path) -> Result<(), String> {
    verify_pinned(&directory.join(XRAY_FILE), XRAY_SHA256)?;
    verify_pinned(&directory.join(WINTUN_FILE), WINTUN_SHA256)?;
    verify_data_file(&directory.join(GEOIP_FILE))?;
    verify_data_file(&directory.join(GEOSITE_FILE))
}

/// Selects the immutable pin for one of the two routing files.
fn data_hash_for_name(name: &str) -> Result<&'static str, String> {
    match name {
        GEOIP_FILE => Ok(GEOIP_SHA256),
        GEOSITE_FILE => Ok(GEOSITE_SHA256),
        _ => Err("Неизвестная база маршрутов VPN.".to_string()),
    }
}

/// Checks size and the independently pinned SHA-256 of a routing database.
pub fn verify_data_file(path: &Path) -> Result<(), String> {
    let name = path.file_name().and_then(|value| value.to_str()).unwrap_or_default();
    verify_data_file_hash(path, data_hash_for_name(name)?)
}

fn verify_data_file_hash(path: &Path, expected: &str) -> Result<(), String> {
    let metadata = std::fs::metadata(path)
        .map_err(|_| "Не хватает базы маршрутов VPN. Переустановите приложение.".to_string())?;
    if !metadata.is_file() || metadata.len() < MIN_DATA_BYTES {
        return Err("База маршрутов VPN повреждена. Переустановите приложение.".to_string());
    }
    if hash_file(path)? != expected {
        return Err("База маршрутов VPN изменена или повреждена. Запуск остановлен.".to_string());
    }
    Ok(())
}

fn verify_pinned(path: &Path, expected: &str) -> Result<(), String> {
    if !path.is_file() {
        return Err("Компонент VPN не установлен. Переустановите приложение.".to_string());
    }
    if hash_file(path)? != expected {
        return Err("Компонент VPN изменён или повреждён. Запуск остановлен.".to_string());
    }
    Ok(())
}

/// Pinned hash of the VPN core, for the engine manifest.
pub fn xray_pin() -> &'static str {
    XRAY_SHA256
}

/// Pinned hash of the TUN library, for the engine manifest.
pub fn wintun_pin() -> &'static str {
    WINTUN_SHA256
}

/// Files the engine directory must contain, in copy order.
pub fn engine_files() -> [&'static str; 4] {
    [XRAY_FILE, WINTUN_FILE, GEOIP_FILE, GEOSITE_FILE]
}

/// Verifies that the client image at `path` is the recorded one.
///
/// A recorded hash is required: an install that never recorded one cannot be
/// trusted to hand out privileged commands, and says so instead of guessing.
pub fn verify_client_image(path: &Path, recorded: &str) -> Result<(), String> {
    if recorded.len() != 64 {
        return Err("Служба защиты не настроена. Переустановите приложение.".to_string());
    }
    let actual = hash_file(path)?;
    if actual != recorded {
        return Err("Приложение изменено. Служба защиты отклонила запрос.".to_string());
    }
    Ok(())
}

/// Copies a verified engine binary into `directory`, atomically.
///
/// The temporary name keeps a partial copy from ever being verified as the
/// real engine, and the rename publishes the file in one step.
pub fn publish_verified(
    source: &Path,
    directory: &Path,
    name: &str,
    expected: &str,
) -> Result<(), String> {
    let actual = hash_file(source)?;
    if actual != expected {
        return Err("Установочный набор VPN повреждён. Установка остановлена.".to_string());
    }
    std::fs::create_dir_all(directory)
        .map_err(|_| "Не удалось создать папку компонентов VPN.".to_string())?;
    let target = directory.join(name);
    let staging: PathBuf = directory.join(format!("{name}.new"));
    let _ = std::fs::remove_file(&staging);
    std::fs::copy(source, &staging)
        .map_err(|_| "Не удалось подготовить компонент VPN.".to_string())?;
    if hash_file(&staging)? != expected {
        let _ = std::fs::remove_file(&staging);
        return Err("Копия компонента VPN не совпала с оригиналом.".to_string());
    }
    if target.exists() {
        let previous = directory.join(format!("{name}.old"));
        let _ = std::fs::remove_file(&previous);
        let _ = std::fs::rename(&target, &previous);
    }
    std::fs::rename(&staging, &target)
        .map_err(|_| "Не удалось установить компонент VPN.".to_string())?;
    Ok(())
}

/// Copies a routing database into the engine directory, atomically.
///
/// The databases have no pinned hash, so the copy is validated by size before
/// it is published and again after the copy. A missing source file is a hard
/// error: publishing only the binaries would produce an engine that accepts no
/// configuration, which is exactly the failure this is meant to prevent.
pub fn publish_data_file(source: &Path, directory: &Path, name: &str) -> Result<(), String> {
    publish_data_file_with_hash(source, directory, name, data_hash_for_name(name)?)
}

fn publish_data_file_with_hash(
    source: &Path,
    directory: &Path,
    name: &str,
    expected: &str,
) -> Result<(), String> {
    verify_data_file_hash(source, expected)?;
    std::fs::create_dir_all(directory)
        .map_err(|_| "Не удалось создать папку компонентов VPN.".to_string())?;
    let target = directory.join(name);
    let staging: PathBuf = directory.join(format!("{name}.new"));
    let _ = std::fs::remove_file(&staging);
    std::fs::copy(source, &staging)
        .map_err(|_| "Не удалось подготовить базу маршрутов VPN.".to_string())?;
    if let Err(message) = verify_data_file_hash(&staging, expected) {
        let _ = std::fs::remove_file(&staging);
        return Err(message);
    }
    if target.exists() {
        let previous = directory.join(format!("{name}.old"));
        let _ = std::fs::remove_file(&previous);
        let _ = std::fs::rename(&target, &previous);
    }
    std::fs::rename(&staging, &target)
        .map_err(|_| "Не удалось установить базу маршрутов VPN.".to_string())?;
    Ok(())
}

/// Ensures the engine directory exists, is readable by the client and writable
/// only by SYSTEM and administrators.
pub fn harden_directory(directory: &Path) -> Result<(), String> {
    std::fs::create_dir_all(directory)
        .map_err(|_| "Не удалось создать папку компонентов VPN.".to_string())?;
    crate::acl::protect_system_directory(directory)
}

/// File handle used by tests to make sure a locked file cannot be replaced.
#[cfg(test)]
pub fn open_read_only(path: &Path) -> std::io::Result<std::fs::File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("bymevpn-integrity-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("scratch directory");
        root
    }

    fn hex(bytes: &[u8]) -> String {
        let mut digest = Sha256::new();
        digest.update(bytes);
        format!("{:x}", digest.finalize())
    }

    #[test]
    fn a_recorded_client_hash_is_required_and_enforced() {
        let dir = scratch("client");
        let image = dir.join("ByMeVPN.exe");
        std::fs::write(&image, b"trusted client image").unwrap();
        let recorded = hex(b"trusted client image");

        assert!(verify_client_image(&image, &recorded).is_ok());
        // A replaced binary at the recorded path is refused.
        std::fs::write(&image, b"replaced client image").unwrap();
        assert!(verify_client_image(&image, &recorded).is_err());
        // An install that recorded nothing never hands out privileged commands.
        assert!(verify_client_image(&image, "").is_err());
        assert!(verify_client_image(&image, "not-a-hash").is_err());
        // A missing image is a failure, not an empty hash match.
        std::fs::remove_file(&image).unwrap();
        assert!(verify_client_image(&image, &recorded).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tampered_engine_bundle_is_never_published() {
        let dir = scratch("engine");
        let source = dir.join("xray.exe.source");
        let engine = dir.join("engine");
        std::fs::create_dir_all(&engine).unwrap();
        std::fs::write(&source, b"official core").unwrap();

        let good = hex(b"official core");
        publish_verified(&source, &engine, "xray.exe", &good).expect("published");
        assert_eq!(hash_file(&engine.join("xray.exe")).unwrap(), good);
        // No staging file survives a successful publish.
        assert!(!engine.join("xray.exe.new").exists());

        // A modified source cannot replace the published engine.
        std::fs::write(&source, b"modified core").unwrap();
        assert!(publish_verified(&source, &engine, "xray.exe", &good).is_err());
        assert_eq!(hash_file(&engine.join("xray.exe")).unwrap(), good);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn engine_verification_rejects_anything_but_the_pinned_builds() {
        let dir = scratch("pinned");
        assert!(verify_engine_dir(&dir).is_err());
        std::fs::write(dir.join(XRAY_FILE), b"not the pinned core").unwrap();
        std::fs::write(dir.join(WINTUN_FILE), b"not the pinned tun").unwrap();
        assert!(verify_engine_dir(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn routing_database_validation_checks_size_and_sha256() {
        let dir = scratch("data");
        let path = dir.join(GEOIP_FILE);
        assert!(verify_data_file(&path).is_err());
        std::fs::write(&path, b"tiny").unwrap();
        assert!(verify_data_file_hash(&path, &"0".repeat(64)).is_err());

        let valid = vec![0u8; MIN_DATA_BYTES as usize + 1];
        let expected = hex(&valid);
        std::fs::write(&path, &valid).unwrap();
        assert!(verify_data_file_hash(&path, &expected).is_ok());

        std::fs::write(&path, vec![1u8; MIN_DATA_BYTES as usize + 1]).unwrap();
        assert!(verify_data_file_hash(&path, &expected).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_data_file_is_published_only_when_its_pin_matches() {
        let dir = scratch("data-publish");
        let source = dir.join("geosite.dat.source");
        let engine = dir.join("engine");
        std::fs::write(&source, b"tiny").unwrap();
        let valid = vec![1u8; MIN_DATA_BYTES as usize + 1];
        let expected = hex(&valid);
        assert!(publish_data_file_with_hash(&source, &engine, GEOSITE_FILE, &expected).is_err());
        assert!(!engine.join(GEOSITE_FILE).exists());
        std::fs::write(&source, &valid).unwrap();
        publish_data_file_with_hash(&source, &engine, GEOSITE_FILE, &expected).expect("published");
        assert!(engine.join(GEOSITE_FILE).exists());
        assert!(!engine.join("geosite.dat.new").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
