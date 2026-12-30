//! The installation files, carried inside the installer executable.
//!
//! The build appends one ZIP archive and a fixed footer to an unsigned PE
//! bootstrap image. The final self-extracting installer may then receive an
//! Authenticode WIN_CERTIFICATE table after the footer:
//!
//! ```text
//! [ PE image ][ ZIP archive ][ footer ][ alignment ][ Authenticode table ]
//! ```
//!
//! The archive contains separately signed GUI, service and standalone
//! uninstaller binaries. The uninstaller is never reconstructed by truncating
//! the outer self-extracting installer.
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
    /// Length of the unsigned bootstrap PE image at the start of the installer.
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

/// Reads a PE file range without reading or trusting bytes outside the file.
fn read_at<R: Read + Seek>(
    source: &mut R,
    total: u64,
    offset: u64,
    buffer: &mut [u8],
    detail: &'static str,
) -> Result<(), String> {
    let end = offset
        .checked_add(buffer.len() as u64)
        .ok_or_else(|| corrupt(detail))?;
    if end > total {
        return Err(corrupt(detail));
    }
    source
        .seek(SeekFrom::Start(offset))
        .map_err(|_| corrupt(detail))?;
    source.read_exact(buffer).map_err(|_| corrupt(detail))
}

/// Returns the start of the Authenticode certificate table, if present.
///
/// The PE security directory is unusual: its VirtualAddress is a file offset,
/// not an RVA. Authenticode places the WIN_CERTIFICATE table at the end of the
/// file, after the installer's private payload footer.
fn certificate_table_offset<R: Read + Seek>(
    source: &mut R,
    total: u64,
) -> Result<Option<u64>, String> {
    let mut dos = [0u8; 0x40];
    read_at(source, total, 0, &mut dos, "заголовок DOS повреждён")?;
    if &dos[..2] != b"MZ" {
        return Err(corrupt("заголовок PE отсутствует"));
    }

    let pe_offset = u32::from_le_bytes(dos[0x3c..0x40].try_into().unwrap()) as u64;
    if pe_offset < 0x40 {
        return Err(corrupt("неверное смещение PE"));
    }
    let mut pe = [0u8; 24];
    read_at(source, total, pe_offset, &mut pe, "заголовок PE повреждён")?;
    if &pe[..4] != b"PE\0\0" {
        return Err(corrupt("сигнатура PE не совпадает"));
    }

    let optional_size = u16::from_le_bytes(pe[20..22].try_into().unwrap()) as u64;
    let optional_offset = pe_offset + 24;
    let optional_end = optional_offset
        .checked_add(optional_size)
        .ok_or_else(|| corrupt("неверный размер PE"))?;
    if optional_end > total || optional_size < 2 {
        return Err(corrupt("заголовок PE обрезан"));
    }

    let mut magic = [0u8; 2];
    read_at(
        source,
        total,
        optional_offset,
        &mut magic,
        "неверный формат PE",
    )?;
    let (number_of_directories_offset, directories_offset) =
        match u16::from_le_bytes(magic) {
            0x10b => (92u64, 96u64),  // PE32
            0x20b => (108u64, 112u64), // PE32+
            _ => return Err(corrupt("неподдерживаемый формат PE")),
        };
    if number_of_directories_offset + 4 > optional_size {
        return Err(corrupt("каталог PE обрезан"));
    }

    let mut number_of_directories = [0u8; 4];
    read_at(
        source,
        total,
        optional_offset + number_of_directories_offset,
        &mut number_of_directories,
        "каталог PE повреждён",
    )?;
    if u32::from_le_bytes(number_of_directories) <= 4 {
        return Ok(None);
    }

    let security_entry_relative = directories_offset + 4 * 8;
    if security_entry_relative + 8 > optional_size {
        return Err(corrupt("каталог сертификатов PE обрезан"));
    }
    let mut security_entry = [0u8; 8];
    read_at(
        source,
        total,
        optional_offset + security_entry_relative,
        &mut security_entry,
        "каталог сертификатов PE повреждён",
    )?;
    let certificate_offset =
        u32::from_le_bytes(security_entry[..4].try_into().unwrap()) as u64;
    let certificate_size =
        u32::from_le_bytes(security_entry[4..].try_into().unwrap()) as u64;

    if certificate_offset == 0 && certificate_size == 0 {
        return Ok(None);
    }
    if certificate_offset == 0
        || certificate_size == 0
        || certificate_offset % 8 != 0
        || certificate_size % 8 != 0
        || certificate_offset
            .checked_add(certificate_size)
            .filter(|end| *end == total)
            .is_none()
    {
        return Err(corrupt("неверная таблица Authenticode"));
    }

    // Validate every WIN_CERTIFICATE record rather than merely trusting a
    // non-zero directory entry. Multiple aligned records are permitted.
    let mut cursor = certificate_offset;
    let table_end = certificate_offset + certificate_size;
    while cursor < table_end {
        let remaining = table_end - cursor;
        let mut header = [0u8; 8];
        read_at(
            source,
            total,
            cursor,
            &mut header,
            "запись Authenticode обрезана",
        )?;
        let length = u32::from_le_bytes(header[..4].try_into().unwrap()) as u64;
        let revision = u16::from_le_bytes(header[4..6].try_into().unwrap());
        let certificate_type = u16::from_le_bytes(header[6..8].try_into().unwrap());
        if length < 8
            || (revision != 0x0100 && revision != 0x0200)
            || certificate_type != 0x0002
        {
            return Err(corrupt("неверная запись Authenticode"));
        }
        let aligned_length = length
            .checked_add(7)
            .map(|value| value & !7)
            .ok_or_else(|| corrupt("неверный размер Authenticode"))?;
        if aligned_length > remaining {
            return Err(corrupt("таблица Authenticode обрезана"));
        }
        cursor += aligned_length;
    }

    if cursor != table_end {
        return Err(corrupt("размер таблицы Authenticode не совпадает"));
    }
    Ok(Some(certificate_offset))
}

/// Reads the private payload footer immediately before an optional Authenticode
/// certificate table. The PE signing tool may add up to seven zero alignment
/// bytes between the private footer and the aligned WIN_CERTIFICATE table.
fn read_payload_footer<R: Read + Seek>(
    source: &mut R,
    total: u64,
) -> Result<Payload, String> {
    let certificate_offset = certificate_table_offset(source, total)?;
    let content_end = certificate_offset.unwrap_or(total);
    if content_end <= FOOTER_LEN {
        return Err("В этом файле нет набора для установки. Скачайте установщик заново.".into());
    }

    let max_padding = if certificate_offset.is_some() { 7u64 } else { 0u64 };
    for padding in 0..=max_padding {
        let Some(footer_offset) = content_end.checked_sub(FOOTER_LEN + padding) else {
            continue;
        };
        let mut footer = vec![0u8; FOOTER_LEN as usize];
        if read_at(
            source,
            total,
            footer_offset,
            &mut footer,
            "footer установщика повреждён",
        )
        .is_err()
        {
            continue;
        }
        if &footer[..16] != MAGIC {
            continue;
        }

        let image_len = u64::from_le_bytes(footer[16..24].try_into().unwrap());
        let len = u64::from_le_bytes(footer[24..32].try_into().unwrap());
        let mut digest = [0u8; 32];
        digest.copy_from_slice(&footer[32..64]);
        let version = String::from_utf8_lossy(&footer[64..80])
            .trim_end_matches('\0')
            .trim()
            .to_string();

        let footer_end = footer_offset + FOOTER_LEN;
        let expected_end = image_len.checked_add(len).and_then(|value| value.checked_add(FOOTER_LEN));
        if image_len < 1024 || len == 0 || expected_end != Some(footer_end) {
            return Err(corrupt("размер не совпадает"));
        }

        let padding_len = content_end - footer_end;
        if padding_len > 7 {
            return Err(corrupt("неверное выравнивание Authenticode"));
        }
        if padding_len > 0 {
            let mut gap = [0u8; 7];
            read_at(
                source,
                total,
                footer_end,
                &mut gap[..padding_len as usize],
                "неверное выравнивание Authenticode",
            )?;
            if gap[..padding_len as usize].iter().any(|byte| *byte != 0) {
                return Err(corrupt("посторонние данные после footer"));
            }
        }

        return Ok(Payload {
            image_len,
            len,
            digest,
            version,
        });
    }

    Err("В этом файле нет набора для установки. Скачайте установщик заново.".into())
}

/// Reads and checks the footer of this executable.
pub fn read_own() -> Result<Payload, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let total = std::fs::metadata(&exe)
        .map_err(|error| error.to_string())?
        .len();
    let mut file = File::open(&exe).map_err(|error| error.to_string())?;
    read_payload_footer(&mut file, total)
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


}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const IMAGE_LEN: usize = 0x400;
    const OPTIONAL_OFFSET: usize = 0x98;
    const SECURITY_ENTRY_OFFSET: usize = OPTIONAL_OFFSET + 112 + 4 * 8;

    fn sample_executable(signed: bool, padding: usize) -> Vec<u8> {
        let archive = b"ZIPDATA";
        let mut bytes = vec![0u8; IMAGE_LEN];

        // Minimal PE32+ header with a populated security data-directory slot.
        bytes[..2].copy_from_slice(b"MZ");
        bytes[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        bytes[0x80..0x84].copy_from_slice(b"PE\0\0");
        bytes[0x80 + 20..0x80 + 22].copy_from_slice(&0xF0u16.to_le_bytes());
        bytes[OPTIONAL_OFFSET..OPTIONAL_OFFSET + 2].copy_from_slice(&0x20Bu16.to_le_bytes());
        bytes[OPTIONAL_OFFSET + 108..OPTIONAL_OFFSET + 112]
            .copy_from_slice(&16u32.to_le_bytes());

        bytes.extend_from_slice(archive);
        let mut footer = Vec::with_capacity(FOOTER_LEN as usize);
        footer.extend_from_slice(MAGIC);
        footer.extend_from_slice(&(IMAGE_LEN as u64).to_le_bytes());
        footer.extend_from_slice(&(archive.len() as u64).to_le_bytes());
        footer.extend_from_slice(&Sha256::digest(archive));
        let mut version = [0u8; 16];
        version[..6].copy_from_slice(b"0.0.17");
        footer.extend_from_slice(&version);
        assert_eq!(footer.len() as u64, FOOTER_LEN);
        bytes.extend_from_slice(&footer);

        if signed {
            bytes.extend(std::iter::repeat(0u8).take(padding));
            let certificate_offset = bytes.len() as u32;
            let certificate_size = 16u32;
            // WIN_CERTIFICATE: length, revision, PKCS_SIGNED_DATA, test bytes.
            bytes.extend_from_slice(&16u32.to_le_bytes());
            bytes.extend_from_slice(&0x0200u16.to_le_bytes());
            bytes.extend_from_slice(&0x0002u16.to_le_bytes());
            bytes.extend_from_slice(&[0xA5; 8]);
            bytes[SECURITY_ENTRY_OFFSET..SECURITY_ENTRY_OFFSET + 4]
                .copy_from_slice(&certificate_offset.to_le_bytes());
            bytes[SECURITY_ENTRY_OFFSET + 4..SECURITY_ENTRY_OFFSET + 8]
                .copy_from_slice(&certificate_size.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn reads_unsigned_installer_footer_at_eof() {
        let bytes = sample_executable(false, 0);
        let mut cursor = Cursor::new(bytes.clone());
        let payload = read_payload_footer(&mut cursor, bytes.len() as u64).unwrap();
        assert_eq!(payload.image_len, IMAGE_LEN as u64);
        assert_eq!(payload.len, 7);
        assert_eq!(payload.version, "0.0.17");
    }

    #[test]
    fn reads_signed_installer_footer_before_authenticode_table() {
        let bytes = sample_executable(true, 1);
        let mut cursor = Cursor::new(bytes.clone());
        let payload = read_payload_footer(&mut cursor, bytes.len() as u64).unwrap();
        assert_eq!(payload.image_len, IMAGE_LEN as u64);
        assert_eq!(payload.len, 7);
        assert_eq!(payload.version, "0.0.17");
        assert_eq!(
            certificate_table_offset(&mut cursor, bytes.len() as u64).unwrap(),
            Some((IMAGE_LEN + 7 + FOOTER_LEN as usize + 1) as u64)
        );
    }

    #[test]
    fn rejects_authenticode_table_that_does_not_reach_eof() {
        let mut bytes = sample_executable(true, 1);
        bytes[SECURITY_ENTRY_OFFSET + 4..SECURITY_ENTRY_OFFSET + 8]
            .copy_from_slice(&8u32.to_le_bytes());
        let mut cursor = Cursor::new(bytes.clone());
        assert!(read_payload_footer(&mut cursor, bytes.len() as u64).is_err());
    }

    #[test]
    fn rejects_non_authenticode_certificate_type() {
        let mut bytes = sample_executable(true, 1);
        let certificate_offset = u32::from_le_bytes(
            bytes[SECURITY_ENTRY_OFFSET..SECURITY_ENTRY_OFFSET + 4]
                .try_into()
                .unwrap(),
        ) as usize;
        bytes[certificate_offset + 6..certificate_offset + 8]
            .copy_from_slice(&0x0001u16.to_le_bytes());
        let mut cursor = Cursor::new(bytes.clone());
        assert!(read_payload_footer(&mut cursor, bytes.len() as u64).is_err());
    }
}
