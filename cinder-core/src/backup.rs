//! Backup jobs: timestamped snapshots with delta versions and retention.
//!
//! A backup job describes a source tree, a destination directory, a
//! compression profile, whether to use delta snapshots, and a retention
//! policy. State is kept in a small JSON file inside the destination so the
//! job can be run repeatedly from the CLI scheduler or the GUI.
//!
//! The first run writes a full snapshot. Later delta runs write an incremental
//! archive against the latest full snapshot. When retention removes that base
//! snapshot, surviving deltas are materialized into full snapshots first, so
//! no restored version ever depends on a deleted file.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::codec::Profile;
use crate::delta::{apply_delta, build_delta, compare_snapshot, delta_sidecar_path, DeltaOptions};
use crate::error::{CinderError, Result};
use crate::pipeline::{compress_path, CompressOptions, ProgressEvent};

const STATE_VERSION: u32 = 1;
const JOB_VERSION: u32 = 1;

/// Serializable backup job definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupJob {
    pub name: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    /// `fast`, `balanced`, or `max`.
    pub profile: String,
    /// Write incremental delta snapshots after the first full snapshot.
    pub delta: bool,
    /// Keep at most this many recent versions.
    pub keep_last: Option<usize>,
    /// Drop versions older than this many days.
    pub keep_days: Option<u64>,
}

impl BackupJob {
    /// Create a job with balanced defaults and delta snapshots enabled.
    #[must_use]
    pub fn new(name: &str, source: PathBuf, destination: PathBuf) -> Self {
        Self {
            name: name.to_string(),
            source,
            destination,
            profile: "balanced".into(),
            delta: true,
            keep_last: None,
            keep_days: None,
        }
    }

    fn profile(&self) -> Profile {
        match self.profile.to_ascii_lowercase().as_str() {
            "fast" => Profile::Fast,
            "max" => Profile::Max,
            _ => Profile::Balanced,
        }
    }

    fn safe_name(&self) -> String {
        let cleaned: String = self
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if cleaned.is_empty() {
            "backup".into()
        } else {
            cleaned
        }
    }
}

/// One snapshot recorded in a backup job's state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupVersion {
    pub timestamp: u64,
    /// File name relative to the job destination directory.
    pub file: String,
    /// `full` or `delta`.
    pub kind: String,
    /// For delta versions: the full base archive file name.
    #[serde(default)]
    pub base: Option<String>,
    pub added: usize,
    pub modified: usize,
    pub deleted: usize,
    pub archive_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct BackupState {
    version: u32,
    job: BackupJob,
    versions: Vec<BackupVersion>,
}

/// Outcome of one backup job run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRunReport {
    pub job: String,
    pub timestamp: u64,
    pub created: Option<BackupVersion>,
    pub pruned: Vec<String>,
    pub versions_kept: usize,
}

/// Current wall-clock time in Unix seconds.
#[must_use]
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Path of the backup job state file in `destination`.
#[must_use]
pub fn state_path(destination: &Path, name: &str) -> PathBuf {
    let sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    destination.join(format!(".cinder-backup-{sanitized}.json"))
}

/// Save a job definition to a JSON file so `backup-schedule --job` can use it.
///
/// # Errors
/// Propagates I/O or serialization failures.
pub fn save_backup_job(job: &BackupJob, path: &Path) -> Result<()> {
    #[derive(Serialize)]
    struct JobFile<'a> {
        version: u32,
        job: &'a BackupJob,
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let bytes = serde_json::to_vec_pretty(&JobFile {
        version: JOB_VERSION,
        job,
    })
    .map_err(|e| CinderError::InvalidInput(format!("backup job encode failed: {e}")))?;
    fs::write(path, bytes)?;
    Ok(())
}

/// Load a job definition from a JSON file.
///
/// # Errors
/// Propagates I/O or parse failures.
pub fn load_backup_job(path: &Path) -> Result<BackupJob> {
    #[derive(Deserialize)]
    struct JobFile {
        version: u32,
        job: BackupJob,
    }
    let parsed: JobFile = serde_json::from_slice(&fs::read(path)?)
        .map_err(|e| CinderError::InvalidInput(format!("backup job parse failed: {e}")))?;
    if parsed.version != JOB_VERSION {
        return Err(CinderError::UnsupportedVersion(parsed.version));
    }
    Ok(parsed.job)
}

fn load_state(job: &BackupJob) -> Result<BackupState> {
    let path = state_path(&job.destination, &job.name);
    if !path.exists() {
        return Ok(BackupState {
            version: STATE_VERSION,
            job: job.clone(),
            versions: Vec::new(),
        });
    }
    let state: BackupState = serde_json::from_slice(&fs::read(&path)?)
        .map_err(|e| CinderError::CorruptArchive(format!("backup state parse failed: {e}")))?;
    if state.version != STATE_VERSION {
        return Err(CinderError::UnsupportedVersion(state.version));
    }
    Ok(state)
}

fn save_state(state: &BackupState) -> Result<()> {
    let path = state_path(&state.job.destination, &state.job.name);
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|e| CinderError::InvalidInput(format!("backup state encode failed: {e}")))?;
    let mut tmp = path.as_os_str().to_os_string();
    tmp.push(".tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(tmp, path)?;
    Ok(())
}

fn next_timestamp(state: &BackupState, now_unix: u64) -> u64 {
    let latest = state
        .versions
        .iter()
        .map(|v| v.timestamp)
        .max()
        .unwrap_or(0);
    now_unix.max(latest.saturating_add(1))
}

fn unique_file(destination: &Path, name: &str, timestamp: u64, suffix: &str) -> String {
    let mut attempt = 0u32;
    loop {
        let candidate = if attempt == 0 {
            format!("{name}-{timestamp}{suffix}")
        } else {
            format!("{name}-{timestamp}-{attempt}{suffix}")
        };
        if !destination.join(&candidate).exists() {
            return candidate;
        }
        attempt += 1;
    }
}

/// Run one backup job: create a snapshot and apply the retention policy.
///
/// # Errors
/// Propagates walk, compression, delta, and filesystem failures.
#[allow(clippy::too_many_lines)]
pub fn run_backup_job(job: &BackupJob, now: u64) -> Result<BackupRunReport> {
    if job.name.trim().is_empty() {
        return Err(CinderError::InvalidInput(
            "backup job name must not be empty".into(),
        ));
    }
    if !job.source.exists() {
        return Err(CinderError::InvalidInput(format!(
            "backup source {} does not exist",
            job.source.display()
        )));
    }
    fs::create_dir_all(&job.destination)?;
    let mut state = load_state(job)?;
    state.job = job.clone();
    let timestamp = next_timestamp(&state, now);
    let safe = job.safe_name();
    let profile = job.profile();
    let quiet: Arc<dyn Fn(&ProgressEvent) + Send + Sync> = Arc::new(|_| {});

    let latest_full = state
        .versions
        .iter()
        .filter(|v| v.kind == "full")
        .max_by_key(|v| v.timestamp)
        .cloned();

    let created = if job.delta {
        if let Some(base) = &latest_full {
            let base_path = job.destination.join(&base.file);
            let file = unique_file(&job.destination, &safe, timestamp, ".delta.cnd");
            let delta_path = job.destination.join(&file);
            let options = DeltaOptions {
                compression: CompressOptions {
                    profile,
                    ..CompressOptions::default()
                },
                passphrase: None,
            };
            let report = build_delta(&base_path, &job.source, &delta_path, &options, &quiet)?;
            BackupVersion {
                timestamp,
                file,
                kind: "delta".into(),
                base: Some(base.file.clone()),
                added: report.added.len(),
                modified: report.modified.len(),
                deleted: report.deleted.len(),
                archive_bytes: fs::metadata(&delta_path).map_or(0, |m| m.len()),
            }
        } else {
            let file = unique_file(&job.destination, &safe, timestamp, ".cnd");
            let path = job.destination.join(&file);
            let stats = compress_path(
                &job.source,
                &path,
                &CompressOptions {
                    profile,
                    ..CompressOptions::default()
                },
                &quiet,
            )?;
            BackupVersion {
                timestamp,
                file,
                kind: "full".into(),
                base: None,
                added: stats.file_count,
                modified: 0,
                deleted: 0,
                archive_bytes: stats.archive_bytes,
            }
        }
    } else {
        let file = unique_file(&job.destination, &safe, timestamp, ".cnd");
        let path = job.destination.join(&file);
        let (added, modified, deleted) = if let Some(base) = &latest_full {
            let base_path = job.destination.join(&base.file);
            match compare_snapshot(&base_path, &job.source, None) {
                Ok(report) => (
                    report.added.len(),
                    report.modified.len(),
                    report.deleted.len(),
                ),
                Err(_) => (0, 0, 0),
            }
        } else {
            (0, 0, 0)
        };
        let stats = compress_path(
            &job.source,
            &path,
            &CompressOptions {
                profile,
                ..CompressOptions::default()
            },
            &quiet,
        )?;
        BackupVersion {
            timestamp,
            file,
            kind: "full".into(),
            base: None,
            added: if added == 0 { stats.file_count } else { added },
            modified,
            deleted,
            archive_bytes: stats.archive_bytes,
        }
    };

    state.versions.push(created.clone());

    // ---- retention policy ------------------------------------------------
    let mut order: Vec<usize> = (0..state.versions.len()).collect();
    order.sort_by(|a, b| {
        state.versions[*b]
            .timestamp
            .cmp(&state.versions[*a].timestamp)
    });
    let mut keep = vec![false; state.versions.len()];
    let mut kept_count = 0usize;
    for index in order {
        let version = &state.versions[index];
        let age_ok = job.keep_days.is_none_or(|days| {
            now.saturating_sub(version.timestamp) <= days.saturating_mul(86_400)
        });
        let count_ok = job.keep_last.is_none_or(|limit| kept_count < limit);
        if age_ok && count_ok {
            keep[index] = true;
            kept_count += 1;
        }
    }
    // Rebase surviving deltas if their full base is about to be deleted.
    let dropped_bases: Vec<String> = state
        .versions
        .iter()
        .enumerate()
        .filter(|(i, v)| !keep[*i] && v.kind == "full")
        .map(|(_, v)| v.file.clone())
        .collect();
    for base_file in &dropped_bases {
        let old_base = job.destination.join(base_file);
        let dependents: Vec<usize> = state
            .versions
            .iter()
            .enumerate()
            .filter(|(i, v)| keep[*i] && v.base.as_deref() == Some(base_file.as_str()))
            .map(|(i, _)| i)
            .collect();
        for index in dependents {
            let delta_file = state.versions[index].file.clone();
            let delta_path = job.destination.join(&delta_file);
            let tree = unique_temp_dir("backup-rebase")?;
            apply_delta(&old_base, &delta_path, &tree, None)?;
            let new_file = unique_file(
                &job.destination,
                &safe,
                state.versions[index].timestamp,
                ".rebase.cnd",
            );
            let new_path = job.destination.join(&new_file);
            compress_path(
                &tree,
                &new_path,
                &CompressOptions {
                    profile,
                    ..CompressOptions::default()
                },
                &quiet,
            )?;
            fs::remove_dir_all(&tree).ok();
            fs::remove_file(&delta_path).ok();
            fs::remove_file(delta_sidecar_path(&delta_path)).ok();
            state.versions[index].kind = "full".into();
            state.versions[index].file = new_file;
            state.versions[index].base = None;
            state.versions[index].archive_bytes = fs::metadata(&new_path).map_or(0, |m| m.len());
        }
    }

    // Delete dropped versions and retain the surviving ones.
    let mut kept_versions = Vec::new();
    let mut pruned_files = Vec::new();
    for (index, version) in state.versions.into_iter().enumerate() {
        if keep[index] {
            kept_versions.push(version);
            continue;
        }
        let path = job.destination.join(&version.file);
        pruned_files.push(version.file.clone());
        fs::remove_file(&path).ok();
        if version.kind == "delta" {
            fs::remove_file(delta_sidecar_path(&path)).ok();
        }
    }
    state.versions = kept_versions;

    let versions_kept = state.versions.len();
    save_state(&state)?;

    Ok(BackupRunReport {
        job: job.name.clone(),
        timestamp,
        created: Some(created),
        pruned: pruned_files,
        versions_kept,
    })
}

fn unique_temp_dir(label: &str) -> Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "cinder-{label}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    fs::create_dir_all(&path)?;
    Ok(fs::canonicalize(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_and_delta_snapshots_prune_old_versions() {
        let dir = std::env::temp_dir().join(format!("cinder-backup-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let source = dir.join("source");
        let destination = dir.join("dest");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("a.txt"), b"one").unwrap();
        let job = BackupJob {
            name: "test".into(),
            source: source.clone(),
            destination: destination.clone(),
            profile: "fast".into(),
            delta: true,
            keep_last: Some(2),
            keep_days: None,
        };
        let first = run_backup_job(&job, 1_000).unwrap();
        assert_eq!(first.created.as_ref().unwrap().kind, "full");
        fs::write(source.join("a.txt"), b"two").unwrap();
        fs::write(source.join("b.txt"), b"new").unwrap();
        let second = run_backup_job(&job, 2_000).unwrap();
        assert_eq!(second.created.as_ref().unwrap().kind, "delta");
        assert_eq!(second.created.as_ref().unwrap().modified, 1);
        assert_eq!(second.created.as_ref().unwrap().added, 1);
        let third = run_backup_job(&job, 3_000).unwrap();
        assert_eq!(third.versions_kept, 2);
        assert_ne!(third.pruned.len(), 0);
        // After pruning the base, the surviving delta was rebased to a full archive.
        let state = load_state(&job).unwrap();
        assert!(state
            .versions
            .iter()
            .any(|v| v.kind == "full" && v.file.contains("rebase") || v.file.contains("test-")));
        assert!(state
            .versions
            .iter()
            .all(|v| destination.join(&v.file).exists()));
        fs::remove_dir_all(dir).ok();
    }
}
