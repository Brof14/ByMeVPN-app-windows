//! The installation files, carried inside the installer executable.
//!
//! The build appends one ZIP archive to the end of `ByMeVPN-Setup.exe` and a
//! fixed footer that points at it. A plain appended archive keeps the "one
//! file" promise, needs no temporary extraction, and lets the uninstaller be
//! copied out of the same executable without its payload:
//!
//! ```text
//! [ PE image ][ ZIP archive ][ footer ]
//! ```
//!
//! The footer carries the length of each part and the SHA-256 of the archive,
//! so a truncated or altered download is refused before a single file is
//! written.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const MAGIC: &[u8; 16] = b"BYMEVPN-PAYLOAD1";
/// magic + image length + archive length + archive digest + version text.
pub const FOOTER_LEN: u64 = 16 + 8 + 8 + 32 + 16;

/// Where the payload is and what it must hash to.
pub struct Payload {
    /// Length of the executable itself: the bytes an uninstaller copy needs.
    pub image_len: u64,
    /// Length of the appended archive.
    pub len: u64,
    /// SHA-256 of exactly those `len` bytes.
    pub digest: [u8; 32],
    /// Version of the application inside, read back from the footer.
    pub version: String,
}

fn corrupt(detail: &str) -> String {
    format!("Установочный файл повреждён: {detail}.")
}

/// Reads and checks the footer of this executable.
pub fn read_own() -> Result<Payload, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let total = std::fs::metadata(&exe)
        .map_err(|error| error.to_string())?
        .len();
    if total <= FOOTER_LEN {
        return Err("В этом файле нет набора для установки. Скачайте установщик заново.".into());
    }
    let mut file = File::open(&exe).map_err(|error| error.to_string())?;
    file.seek(SeekFrom::End(-(FOOTER_LEN as i64)))
        .map_err(|error| error.to_string())?;
    let mut footer = vec![0u8; FOOTER_LEN as usize];
    file.read_exact(&mut footer)
        .map_err(|error| error.to_string())?;
    if &footer[..16] != MAGIC {
        return Err("В этом файле нет набора для установки. Скачайте установщик заново.".into());
    }
    let image_len = u64::from_le_bytes(footer[16..24].try_into().unwrap());
    let len = u64::from_le_bytes(footer[24..32].try_into().unwrap());
    let mut digest = [0u8; 32];
    digest.copy_from_slice(&footer[32..64]);
    let version = String::from_utf8_lossy(&footer[64..80])
        .trim_end_matches('\0')
        .trim()
        .to_string();
    if image_len < 1024 || len == 0 || image_len + len + FOOTER_LEN != total {
        return Err(corrupt("размер не совпадает"));
    }
    Ok(Payload {
        image_len,
        len,
        digest,
        version,
    })
}

/// Rejects an archive entry that would write outside the installation folder.
fn safe_entry(name: &Path) -> Result<PathBuf, String> {
    let mut clean = PathBuf::new();
    for part in name.components() {
        match part {
            std::path::Component::Normal(text) => clean.push(text),
            std::path::Component::CurDir => {}
            _ => return Err(format!("Небезопасный путь в наборе: {}", name.display())),
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("Пустое имя файла в наборе.".into());
    }
    Ok(clean)
}

impl Payload {
    /// Verifies the archive and unpacks it into `target`.
    ///
    /// Progress is reported as bytes written out of the total unpacked size, so
    /// the window shows real work instead of a guessed percentage.
    pub fn extract(
        &self,
        target: &Path,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let mut file = File::open(&exe).map_err(|error| error.to_string())?;
        file.seek(SeekFrom::Start(self.image_len))
            .map_err(|error| error.to_string())?;
        let mut remaining = self.len;
        let mut hasher = Sha256::new();
        let mut bytes = Vec::with_capacity(usize::try_from(self.len).unwrap_or(0));
        let mut buffer = vec![0u8; 256 * 1024];
        while remaining > 0 {
            let want = usize::try_from(remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
            let read = file
                .read(&mut buffer[..want])
                .map_err(|error| error.to_string())?;
            if read == 0 {
                return Err(corrupt("файл обрывается"));
            }
            hasher.update(&buffer[..read]);
            bytes.extend_from_slice(&buffer[..read]);
            remaining -= read as u64;
        }
        if hasher.finalize().as_slice() != self.digest {
            return Err(corrupt("контрольная сумма не совпадает"));
        }

        std::fs::create_dir_all(target).map_err(|error| error.to_string())?;
        let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
            .map_err(|error| corrupt(&error.to_string()))?;
        let total: u64 = (0..archive.len())
            .filter_map(|index| archive.by_index(index).ok().map(|entry| entry.size()))
            .sum();
        let mut written = 0u64;
        on_progress(0, total);
        for index in 0..archive.len() {
            let mut entry = archive
                .by_index(index)
                .map_err(|error| corrupt(&error.to_string()))?;
            let Some(name) = entry.enclosed_name() else {
                return Err(format!("Небезопасный путь в наборе: {}", entry.name()));
            };
            let relative = safe_entry(&name)?;
            let destination = target.join(&relative);
            if entry.is_dir() {
                std::fs::create_dir_all(&destination).map_err(|error| error.to_string())?;
                continue;
            }
            if let Some(parent) = destination.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            let mut output = File::create(&destination).map_err(|error| error.to_string())?;
            std::io::copy(&mut entry, &mut output).map_err(|error| error.to_string())?;
            output.flush().map_err(|error| error.to_string())?;
            written += entry.size();
            on_progress(written, total);
        }
        Ok(())
    }

    /// A copy of this executable without the payload, used as the uninstaller.
    pub fn copy_image_without_payload(&self, destination: &Path) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        let mut source = File::open(&exe).map_err(|error| error.to_string())?;
        let mut target = File::create(destination).map_err(|error| error.to_string())?;
        let copied = std::io::copy(
            &mut std::io::Read::take(&mut source, self.image_len),
            &mut target,
        )
        .map_err(|error| error.to_string())?;
        target.flush().map_err(|error| error.to_string())?;
        if copied != self.image_len {
            return Err("Не удалось подготовить удаление приложения.".into());
        }
        Ok(())
    }
}
