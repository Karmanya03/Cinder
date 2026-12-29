//! Self-extracting archive support (SFX).
//!
//! An SFX file is a normal native executable (the Cinder CLI binary) with a
//! `.cnd` archive appended, followed by a 24-byte trailer:
//!
//! ```text
//! [stub executable][archive bytes][u64 offset][u64 length]["CNDSFX01"]
//! ```
//!
//! When the executable starts with no arguments and finds a valid trailer, it
//! extracts the embedded archive into the current directory. This keeps the
//! archive format unchanged and needs no extra installed archiver.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::error::{CinderError, Result};
use crate::extract::{extract_archive, ExtractOptions, ExtractStats};

/// Trailer magic for an embedded archive.
pub const SFX_MAGIC: &[u8; 8] = b"CNDSFX01";
/// Fixed trailer size: offset (8) + length (8) + magic (8).
pub const SFX_TRAILER_LEN: u64 = 24;

#[derive(Debug, Clone, Copy)]
pub struct EmbeddedArchive {
    pub offset: u64,
    pub length: u64,
}

/// Append `archive` bytes after `stub` and write the SFX trailer.
///
/// # Errors
/// Propagates I/O failures.
pub fn create_sfx(stub_exe: &Path, archive: &Path, output: &Path) -> Result<u64> {
    let stub = fs::read(stub_exe)?;
    let payload = fs::read(archive)?;
    let offset = stub.len() as u64;
    let length = payload.len() as u64;
    let mut out = Vec::with_capacity(stub.len() + payload.len() + SFX_TRAILER_LEN as usize);
    out.extend_from_slice(&stub);
    out.extend_from_slice(&payload);
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    out.extend_from_slice(SFX_MAGIC);
    if let Some(parent) = output.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tmp = output.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, &out)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755))?;
    }
    fs::rename(&tmp, output)?;
    Ok(out.len() as u64)
}

/// Locate an embedded archive inside `exe`, if a valid trailer is present.
///
/// # Errors
/// Only I/O failures while reading the executable; a missing or invalid
/// trailer returns `Ok(None)`.
pub fn locate_embedded(exe: &Path) -> Result<Option<EmbeddedArchive>> {
    let mut file = fs::File::open(exe)?;
    let file_len = file.seek(SeekFrom::End(0))?;
    if file_len < SFX_TRAILER_LEN {
        return Ok(None);
    }
    let back = i64::try_from(SFX_TRAILER_LEN)
        .map_err(|_| CinderError::CorruptArchive("SFX trailer length overflow".into()))?;
    file.seek(SeekFrom::End(-back))?;
    let mut trailer = [0u8; 24];
    file.read_exact(&mut trailer)?;
    if &trailer[16..24] != SFX_MAGIC {
        return Ok(None);
    }
    let offset = u64::from_le_bytes(trailer[0..8].try_into().unwrap_or([0; 8]));
    let length = u64::from_le_bytes(trailer[8..16].try_into().unwrap_or([0; 8]));
    let payload_end = offset
        .checked_add(length)
        .ok_or_else(|| CinderError::CorruptArchive("SFX payload offset overflow".into()))?;
    if payload_end > file_len - SFX_TRAILER_LEN {
        return Ok(None);
    }
    Ok(Some(EmbeddedArchive { offset, length }))
}

/// Extract the archive embedded in `exe` into `output_root`.
///
/// # Errors
/// [`CinderError::InvalidInput`] when no embedded archive exists, plus all
/// normal extraction errors.
pub fn extract_embedded(
    exe: &Path,
    output_root: &Path,
    passphrase: Option<&str>,
) -> Result<ExtractStats> {
    let Some(embedded) = locate_embedded(exe)? else {
        return Err(CinderError::InvalidInput(
            "this executable does not contain an embedded Cinder archive".into(),
        ));
    };
    let mut file = fs::File::open(exe)?;
    file.seek(SeekFrom::Start(embedded.offset))?;
    let temp_path = std::env::temp_dir().join(format!(
        "cinder-sfx-{}-{}.cnd",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    {
        let mut out = fs::File::create(&temp_path)?;
        let mut limited = file.take(embedded.length);
        std::io::copy(&mut limited, &mut out)?;
    }
    let opts = ExtractOptions {
        overwrite: false,
        passphrase: passphrase.map(str::to_owned),
        ..ExtractOptions::default()
    };
    let result = extract_archive(&temp_path, output_root, &opts);
    fs::remove_file(&temp_path).ok();
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeds_and_locates_payload() {
        let dir = std::env::temp_dir().join(format!("cinder-sfx-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("stub.bin");
        let archive = dir.join("payload.cnd");
        let output = dir.join("out.bin");
        fs::write(&stub, b"stub-bytes").unwrap();
        fs::write(&archive, b"CINDERv1-demo-payload").unwrap();
        create_sfx(&stub, &archive, &output).unwrap();
        let found = locate_embedded(&output).unwrap().unwrap();
        assert_eq!(found.offset, 10);
        assert_eq!(found.length, 21);
        let bytes = fs::read(&output).unwrap();
        assert_eq!(
            &bytes[found.offset as usize..(found.offset + found.length) as usize],
            b"CINDERv1-demo-payload"
        );
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn plain_file_has_no_embedded_archive() {
        let dir = std::env::temp_dir().join(format!("cinder-sfx-plain-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("plain.bin");
        fs::write(&file, b"not an sfx").unwrap();
        assert!(locate_embedded(&file).unwrap().is_none());
        fs::remove_dir_all(dir).ok();
    }
}
