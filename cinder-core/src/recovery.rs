//! Reed-Solomon recovery records for native Cinder archives.
//!
//! A recovery record is stored as a sidecar file (`<archive>.crec`) beside a
//! `.cnd` archive. It holds a BLAKE3 digest for every fixed-size data block
//! plus parity blocks computed with a systematic Cauchy Reed-Solomon code over
//! GF(256). Up to [`PARITY_PER_GROUP`] damaged or missing blocks in each group
//! of [`DATA_PER_GROUP`] data blocks can be reconstructed.
//!
//! The sidecar format is:
//!
//! ```text
//! 0..8    magic "CNDrec01"
//! 8..12   version (u32, little-endian)
//! 12..16  flags (u32)
//! 16..24  archive length (u64)
//! 24..56  archive BLAKE3 digest (32 bytes)
//! 56..60  shard size (u32)
//! 60..64  data block count (u32)
//! 64..68  parity block count (u32)
//! 68..72  data blocks per group (u32)
//! 72..76  parity blocks per group (u32)
//! 76..80  reserved (u32, zero)
//! 80..    one BLAKE3 hash per data block (32 bytes each)
//! ...     parity blocks (parity_count * shard_size bytes)
//! ```

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CinderError, Result};

const MAGIC: &[u8; 8] = b"CNDrec01";
const VERSION: u32 = 1;
const HEADER_LEN: usize = 80;
const HASH_LEN: usize = 32;
/// Data shards in one Reed-Solomon group.
pub const DATA_PER_GROUP: u32 = 64;
/// Parity shards in one group: six damaged blocks per 64 data blocks.
pub const PARITY_PER_GROUP: u32 = 6;
const MIN_SHARD: u64 = 4096;
const MAX_SHARD: u64 = 1024 * 1024;

/// Result of repairing or checking an archive against its recovery record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryReport {
    pub archive: String,
    pub sidecar: String,
    pub archive_bytes: u64,
    pub data_blocks: u32,
    pub parity_blocks: u32,
    pub damaged_blocks: u32,
    pub repaired_blocks: u32,
    pub verified: bool,
}

/// Path of the recovery sidecar that belongs to `archive`.
#[must_use]
pub fn recovery_path(archive: &Path) -> PathBuf {
    let mut name = archive.as_os_str().to_os_string();
    name.push(".crec");
    PathBuf::from(name)
}

struct Gf {
    exp: [u8; 512],
    log: [u8; 256],
}

impl Gf {
    fn new() -> Self {
        let mut exp = [0u8; 512];
        let mut log = [0u8; 256];
        let mut x: u16 = 1;
        for (i, slot) in exp.iter_mut().take(255).enumerate() {
            *slot = x as u8;
            log[x as usize] = i as u8;
            x <<= 1;
            if x & 0x100 != 0 {
                x ^= 0x11d;
            }
        }
        for i in 255..512 {
            exp[i] = exp[i - 255];
        }
        Self { exp, log }
    }

    fn mul(&self, a: u8, b: u8) -> u8 {
        if a == 0 || b == 0 {
            return 0;
        }
        let idx = usize::from(self.log[a as usize]) + usize::from(self.log[b as usize]);
        self.exp[idx]
    }

    fn inv(&self, a: u8) -> Result<u8> {
        if a == 0 {
            return Err(CinderError::CorruptArchive(
                "singular recovery matrix".into(),
            ));
        }
        let idx = 255 - usize::from(self.log[a as usize]);
        Ok(self.exp[idx])
    }

    /// Cauchy coefficient for parity row `row` and data column `col`.
    fn coeff(&self, row: u32, col: u32) -> Result<u8> {
        // Parity x-coordinates are 0..PARITY_PER_GROUP, data y-coordinates are
        // 64..64+DATA_PER_GROUP, so x != y and every submatrix is invertible.
        let x =
            u8::try_from(row).map_err(|_| CinderError::CorruptArchive("bad parity row".into()))?;
        let y = u8::try_from(col + DATA_PER_GROUP)
            .map_err(|_| CinderError::CorruptArchive("bad data column".into()))?;
        self.inv(x ^ y)
    }
}

fn choose_shard_size(archive_len: u64) -> u64 {
    let per_block = archive_len.div_ceil(u64::from(DATA_PER_GROUP)).max(1);
    let rounded = per_block.div_ceil(4096).saturating_mul(4096);
    rounded.clamp(MIN_SHARD, MAX_SHARD)
}

fn block_len(archive_len: u64, shard_size: u64, index: u32) -> usize {
    let start = u64::from(index) * shard_size;
    let remaining = archive_len.saturating_sub(start);
    usize::try_from(remaining.min(shard_size)).unwrap_or(0)
}

fn block_slice(data: &[u8], shard_size: usize, index: u32) -> Vec<u8> {
    let start = index as usize * shard_size;
    let mut block = vec![0u8; shard_size];
    if start < data.len() {
        let end = (start + shard_size).min(data.len());
        block[..end - start].copy_from_slice(&data[start..end]);
    }
    block
}

/// Create the recovery sidecar for `archive`.
///
/// # Errors
/// Propagates I/O failures, or returns [`CinderError::InvalidInput`] when the
/// archive is too large to index in the on-disk format.
pub fn write_recovery_record(archive: &Path) -> Result<RecoveryReport> {
    let data = fs::read(archive)?;
    let archive_len = data.len() as u64;
    if archive_len == 0 {
        return Err(CinderError::InvalidInput(
            "cannot create a recovery record for an empty archive".into(),
        ));
    }
    let shard_size = choose_shard_size(archive_len);
    let data_blocks_u64 = archive_len.div_ceil(shard_size);
    let data_blocks = u32::try_from(data_blocks_u64)
        .map_err(|_| CinderError::InvalidInput("archive has too many blocks".into()))?;
    let groups = data_blocks.div_ceil(DATA_PER_GROUP);
    let parity_blocks = groups
        .checked_mul(PARITY_PER_GROUP)
        .ok_or_else(|| CinderError::InvalidInput("recovery parity count overflow".into()))?;
    let shard_usize = usize::try_from(shard_size)
        .map_err(|_| CinderError::InvalidInput("shard size does not fit memory".into()))?;

    let digest = blake3::hash(&data);
    let mut sidecar = Vec::with_capacity(
        HEADER_LEN + data_blocks as usize * HASH_LEN + parity_blocks as usize * shard_usize,
    );
    sidecar.extend_from_slice(MAGIC);
    sidecar.extend_from_slice(&VERSION.to_le_bytes());
    sidecar.extend_from_slice(&0u32.to_le_bytes());
    sidecar.extend_from_slice(&archive_len.to_le_bytes());
    sidecar.extend_from_slice(digest.as_bytes());
    sidecar.extend_from_slice(
        &u32::try_from(shard_size)
            .map_err(|_| CinderError::InvalidInput("shard size overflow".into()))?
            .to_le_bytes(),
    );
    sidecar.extend_from_slice(&data_blocks.to_le_bytes());
    sidecar.extend_from_slice(&parity_blocks.to_le_bytes());
    sidecar.extend_from_slice(&DATA_PER_GROUP.to_le_bytes());
    sidecar.extend_from_slice(&PARITY_PER_GROUP.to_le_bytes());
    sidecar.extend_from_slice(&0u32.to_le_bytes());

    for index in 0..data_blocks {
        let start = index as usize * shard_usize;
        let end = (start + shard_usize).min(data.len());
        sidecar.extend_from_slice(blake3::hash(&data[start..end]).as_bytes());
    }

    let gf = Gf::new();
    for group in 0..groups {
        let first = group * DATA_PER_GROUP;
        let count = (data_blocks - first).min(DATA_PER_GROUP);
        let mut shards: Vec<Vec<u8>> = Vec::with_capacity(count as usize);
        for offset in 0..count {
            shards.push(block_slice(&data, shard_usize, first + offset));
        }
        for row in 0..PARITY_PER_GROUP {
            let mut parity = vec![0u8; shard_usize];
            for (col, shard) in shards.iter().enumerate() {
                let coef = gf.coeff(row, u32::try_from(col).unwrap_or(0))?;
                if coef == 0 {
                    continue;
                }
                for (dst, src) in parity.iter_mut().zip(shard.iter()) {
                    *dst ^= gf.mul(coef, *src);
                }
            }
            sidecar.extend_from_slice(&parity);
        }
    }

    let sidecar_path = recovery_path(archive);
    let mut tmp = sidecar_path.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp_path = PathBuf::from(tmp);
    let mut file = fs::File::create(&tmp_path)?;
    file.write_all(&sidecar)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp_path, &sidecar_path)?;

    Ok(RecoveryReport {
        archive: archive.display().to_string(),
        sidecar: sidecar_path.display().to_string(),
        archive_bytes: archive_len,
        data_blocks,
        parity_blocks,
        damaged_blocks: 0,
        repaired_blocks: 0,
        verified: true,
    })
}

struct ParsedSidecar {
    archive_len: u64,
    digest: [u8; 32],
    shard_size: usize,
    data_blocks: u32,
    parity_blocks: u32,
    data_per_group: u32,
    parity_per_group: u32,
    hashes: Vec<[u8; 32]>,
    parity_offset: usize,
    raw: Vec<u8>,
}

fn parse_sidecar(raw: Vec<u8>) -> Result<ParsedSidecar> {
    if raw.len() < HEADER_LEN {
        return Err(CinderError::CorruptArchive(
            "recovery sidecar is truncated".into(),
        ));
    }
    if &raw[0..8] != MAGIC {
        return Err(CinderError::CorruptArchive(
            "bad recovery sidecar magic".into(),
        ));
    }
    let version = u32::from_le_bytes(raw[8..12].try_into().unwrap_or([0; 4]));
    if version != VERSION {
        return Err(CinderError::UnsupportedVersion(version));
    }
    let archive_len = u64::from_le_bytes(raw[16..24].try_into().unwrap_or([0; 8]));
    let digest: [u8; 32] = raw[24..56].try_into().unwrap_or([0; 32]);
    let shard_size = u32::from_le_bytes(raw[56..60].try_into().unwrap_or([0; 4])) as usize;
    let data_blocks = u32::from_le_bytes(raw[60..64].try_into().unwrap_or([0; 4]));
    let parity_blocks = u32::from_le_bytes(raw[64..68].try_into().unwrap_or([0; 4]));
    let data_per_group = u32::from_le_bytes(raw[68..72].try_into().unwrap_or([0; 4]));
    let parity_per_group = u32::from_le_bytes(raw[72..76].try_into().unwrap_or([0; 4]));
    if shard_size == 0
        || data_blocks == 0
        || data_per_group == 0
        || parity_per_group == 0
        || data_per_group > 200
        || parity_per_group > 64
    {
        return Err(CinderError::CorruptArchive(
            "invalid recovery sidecar parameters".into(),
        ));
    }
    if archive_len == 0 || u64::from(data_blocks) != archive_len.div_ceil(shard_size as u64) {
        return Err(CinderError::CorruptArchive(
            "recovery sidecar block count does not match archive length".into(),
        ));
    }
    let expected_parity = data_blocks.div_ceil(data_per_group) * parity_per_group;
    if parity_blocks != expected_parity {
        return Err(CinderError::CorruptArchive(
            "recovery sidecar parity count is inconsistent".into(),
        ));
    }
    let hashes_end = HEADER_LEN
        .checked_add(data_blocks as usize * HASH_LEN)
        .ok_or_else(|| CinderError::CorruptArchive("recovery sidecar size overflow".into()))?;
    let expected_len = hashes_end
        .checked_add(parity_blocks as usize * shard_size)
        .ok_or_else(|| CinderError::CorruptArchive("recovery sidecar size overflow".into()))?;
    if raw.len() != expected_len {
        return Err(CinderError::CorruptArchive(
            "recovery sidecar length is inconsistent".into(),
        ));
    }
    let mut hashes = Vec::with_capacity(data_blocks as usize);
    for i in 0..data_blocks as usize {
        let start = HEADER_LEN + i * HASH_LEN;
        hashes.push(raw[start..start + HASH_LEN].try_into().unwrap_or([0; 32]));
    }
    Ok(ParsedSidecar {
        archive_len,
        digest,
        shard_size,
        data_blocks,
        parity_blocks,
        data_per_group,
        parity_per_group,
        hashes,
        parity_offset: hashes_end,
        raw,
    })
}

/// Repair `archive` from its recovery sidecar.
///
/// The repair is written only after the reconstructed bytes match the recorded
/// full-archive BLAKE3 digest.
///
/// # Errors
/// [`CinderError::CorruptArchive`] when the sidecar is malformed, too many
/// blocks are damaged in one group, or the result does not verify.
#[allow(clippy::too_many_lines)]
pub fn repair_archive(archive: &Path, sidecar_path: Option<&Path>) -> Result<RecoveryReport> {
    let sidecar_path = sidecar_path.map_or_else(|| recovery_path(archive), Path::to_path_buf);
    let parsed = parse_sidecar(fs::read(&sidecar_path)?)?;
    let shard_size = parsed.shard_size;

    let mut current = fs::read(archive).unwrap_or_default();
    if current.len() > parsed.archive_len as usize {
        current.truncate(parsed.archive_len as usize);
    }
    let original_len = current.len();
    current.resize(parsed.archive_len as usize, 0);

    let mut damaged = vec![false; parsed.data_blocks as usize];
    let mut damaged_blocks = 0u32;
    for index in 0..parsed.data_blocks as usize {
        let start = index * shard_size;
        let expected_len = block_len(parsed.archive_len, shard_size as u64, index as u32);
        let end = (start + expected_len).min(current.len());
        let good = start + expected_len <= original_len
            && end >= start
            && *blake3::hash(&current[start..end]).as_bytes() == parsed.hashes[index];
        if !good {
            damaged[index] = true;
            damaged_blocks += 1;
        }
    }

    let mut repaired_blocks = 0u32;
    if damaged_blocks > 0 {
        let gf = Gf::new();
        let groups = parsed.data_blocks.div_ceil(parsed.data_per_group);
        for group in 0..groups {
            let first = group * parsed.data_per_group;
            let count = (parsed.data_blocks - first).min(parsed.data_per_group);
            let erased: Vec<u32> = (0..count)
                .filter(|offset| damaged[(first + *offset) as usize])
                .collect();
            if erased.is_empty() {
                continue;
            }
            let erased_u = erased.len() as u32;
            if erased_u > parsed.parity_per_group {
                return Err(CinderError::CorruptArchive(format!(
                    "{} blocks damaged in group {group}; recovery record can repair at most {}",
                    erased.len(),
                    parsed.parity_per_group
                )));
            }
            let m = erased_u as usize;
            // Build the small linear system for erased data shards.
            let mut matrix = vec![vec![0u8; m]; m];
            for (row, row_vec) in matrix.iter_mut().enumerate() {
                for (slot, erased_col) in row_vec.iter_mut().zip(erased.iter()) {
                    *slot = gf.coeff(row as u32, *erased_col)?;
                }
            }
            let inverse = invert_matrix(&gf, &matrix)?;

            // RHS blocks: parity rows minus the contribution of surviving data.
            let mut rhs: Vec<Vec<u8>> = Vec::with_capacity(m);
            for row in 0..m {
                let offset = parsed.parity_offset
                    + (group * parsed.parity_per_group + row as u32) as usize * shard_size;
                let sl = parsed
                    .raw
                    .get(offset..offset + shard_size)
                    .ok_or_else(|| CinderError::CorruptArchive("parity block truncated".into()))?;
                rhs.push(sl.to_vec());
            }
            for offset in 0..count {
                let data_index = first + offset;
                if damaged[data_index as usize] {
                    continue;
                }
                let start = data_index as usize * shard_size;
                let end = (start + shard_size).min(current.len());
                let shard = &current[start..end];
                for (row, rhs_row) in rhs.iter_mut().enumerate() {
                    let coef = gf.coeff(row as u32, offset)?;
                    if coef == 0 {
                        continue;
                    }
                    for (dst, src) in rhs_row.iter_mut().zip(shard.iter()) {
                        *dst ^= gf.mul(coef, *src);
                    }
                }
            }
            // Solve for each erased shard: X[c] = sum_row inverse[c][row] * RHS[row].
            for (slot, erased_offset) in erased.iter().enumerate() {
                let mut recovered = vec![0u8; shard_size];
                for row in 0..m {
                    let coef = inverse[slot][row];
                    if coef == 0 {
                        continue;
                    }
                    for (dst, src) in recovered.iter_mut().zip(rhs[row].iter()) {
                        *dst ^= gf.mul(coef, *src);
                    }
                }
                let data_index = first + *erased_offset;
                let start = data_index as usize * shard_size;
                let len = block_len(parsed.archive_len, shard_size as u64, data_index)
                    .min(current.len().saturating_sub(start));
                current[start..start + len].copy_from_slice(&recovered[..len]);
                repaired_blocks += 1;
            }
        }
    }

    current.truncate(parsed.archive_len as usize);
    if *blake3::hash(&current).as_bytes() != parsed.digest {
        return Err(CinderError::CorruptArchive(
            "recovery reconstruction did not verify against the recorded archive digest".into(),
        ));
    }
    if repaired_blocks > 0 {
        let tmp = archive.with_extension("crepair.tmp");
        fs::write(&tmp, &current)?;
        fs::rename(&tmp, archive)?;
    }
    Ok(RecoveryReport {
        archive: archive.display().to_string(),
        sidecar: sidecar_path.display().to_string(),
        archive_bytes: parsed.archive_len,
        data_blocks: parsed.data_blocks,
        parity_blocks: parsed.parity_blocks,
        damaged_blocks,
        repaired_blocks,
        verified: true,
    })
}

fn invert_matrix(gf: &Gf, input: &[Vec<u8>]) -> Result<Vec<Vec<u8>>> {
    let n = input.len();
    let mut a: Vec<Vec<u8>> = input.to_vec();
    let mut inv = vec![vec![0u8; n]; n];
    for (i, row) in inv.iter_mut().enumerate() {
        row[i] = 1;
    }
    for col in 0..n {
        let pivot = (col..n)
            .find(|r| a[*r][col] != 0)
            .ok_or_else(|| CinderError::CorruptArchive("recovery matrix is singular".into()))?;
        a.swap(col, pivot);
        inv.swap(col, pivot);
        let scale = gf.inv(a[col][col])?;
        for j in 0..n {
            a[col][j] = gf.mul(a[col][j], scale);
            inv[col][j] = gf.mul(inv[col][j], scale);
        }
        for row in 0..n {
            if row == col {
                continue;
            }
            let factor = a[row][col];
            if factor == 0 {
                continue;
            }
            for j in 0..n {
                a[row][j] ^= gf.mul(factor, a[col][j]);
                inv[row][j] ^= gf.mul(factor, inv[col][j]);
            }
        }
    }
    Ok(inv)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_damaged_blocks_and_truncation() {
        let dir = std::env::temp_dir().join(format!("cinder-recovery-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("data.cnd");
        let payload: Vec<u8> = (0..(300 * 1024usize))
            .map(|i| (i * 37 % 251) as u8)
            .collect();
        fs::write(&archive, &payload).unwrap();
        let report = write_recovery_record(&archive).unwrap();
        assert!(report.parity_blocks >= PARITY_PER_GROUP);
        let mut broken = payload.clone();
        for offset in [100usize, 70_000, 150_000] {
            broken[offset] ^= 0xFF;
        }
        broken.truncate(payload.len() - 5000);
        fs::write(&archive, &broken).unwrap();
        let repaired = repair_archive(&archive, None).unwrap();
        assert!(repaired.damaged_blocks >= 2);
        assert!(repaired.verified);
        assert_eq!(fs::read(&archive).unwrap(), payload);
        fs::remove_dir_all(dir).ok();
    }
}
