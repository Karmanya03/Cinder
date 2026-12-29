//! External malware-scanner hook for extraction.
//!
//! When a scanner command is configured (for example `clamdscan`), extracted
//! files are first written to a temporary file beside the destination, scanned
//! with the configured command, and moved to their final path only when the
//! scanner exits successfully (status 0).
//!
//! The argument `{path}` in the command is replaced with the temporary file
//! path. If no placeholder is present, the path is appended as the last
//! argument.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{CinderError, Result};

/// Split a shell-like command string respecting single and double quotes.
#[must_use]
pub fn parse_command(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\'' | '"' => {
                if quote == Some(ch) {
                    quote = None;
                } else if quote.is_none() {
                    quote = Some(ch);
                } else {
                    current.push(ch);
                }
            }
            '\\' if quote != Some('\'') => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() && quote.is_none() => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Read a scanner command from `CINDER_SCANNER`.
#[must_use]
pub fn scanner_from_env() -> Option<Vec<String>> {
    std::env::var("CINDER_SCANNER")
        .ok()
        .map(|value| parse_command(&value))
        .filter(|command| !command.is_empty())
}

/// Run the configured scanner against one file.
///
/// # Errors
/// [`CinderError::InvalidInput`] when the scanner rejects the file or the
/// command cannot be started.
pub fn scan_file(path: &Path, command: &[String]) -> Result<()> {
    let Some((program, rest)) = command.split_first() else {
        return Err(CinderError::InvalidInput(
            "scanner command must not be empty".into(),
        ));
    };
    let mut replaced = false;
    let mut args: Vec<OsString> = Vec::with_capacity(rest.len() + 1);
    for arg in rest {
        if arg == "{path}" {
            args.push(path.as_os_str().to_os_string());
            replaced = true;
        } else {
            args.push(OsString::from(arg));
        }
    }
    if !replaced {
        args.push(path.as_os_str().to_os_string());
    }
    let status = Command::new(program).args(&args).status().map_err(|e| {
        CinderError::InvalidInput(format!("unable to start scanner {program}: {e}"))
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(CinderError::InvalidInput(format!(
            "scanner rejected extracted file {} (status {status})",
            path.display()
        )))
    }
}

/// Write `data` to `dest` through a temporary file, scanning it first when a
/// scanner command is configured.
///
/// # Errors
/// Propagates I/O errors, scanner rejection, and overwrite refusals.
pub fn write_checked(
    dest: &Path,
    data: &[u8],
    overwrite: bool,
    scan_command: Option<&[String]>,
) -> Result<()> {
    if dest.exists() && !overwrite {
        return Err(CinderError::InvalidInput(format!(
            "refusing to overwrite existing {}",
            dest.display()
        )));
    }
    let Some(command) = scan_command.filter(|c| !c.is_empty()) else {
        let mut out = crate::extract::create_destination(dest, overwrite)?;
        std::io::Write::write_all(&mut out, data)?;
        return Ok(());
    };
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let temp = parent.join(format!(
        ".cinder-scan-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    fs::write(&temp, data)?;
    if let Err(e) = scan_file(&temp, command) {
        fs::remove_file(&temp).ok();
        return Err(e);
    }
    if dest.exists() && overwrite {
        fs::remove_file(dest)?;
    }
    if let Err(e) = fs::rename(&temp, dest) {
        fs::remove_file(&temp).ok();
        return Err(CinderError::Io(e));
    }
    Ok(())
}

/// Create a unique temporary file path next to `dest` for staged writes.
#[must_use]
pub fn staging_path(dest: &Path) -> PathBuf {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!(
        ".cinder-scan-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_quoted_command() {
        assert_eq!(
            parse_command("clamdscan --stream \"--config=/a b\" {path}"),
            vec!["clamdscan", "--stream", "--config=/a b", "{path}"]
        );
    }

    #[test]
    fn rejects_when_scanner_fails() {
        let dir = std::env::temp_dir().join(format!("cinder-scan-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("out.txt");
        #[cfg(windows)]
        let command = vec!["cmd".to_string(), "/C".to_string(), "exit 1".to_string()];
        #[cfg(not(windows))]
        let command = vec!["false".to_string()];
        let err = write_checked(&dest, b"payload", false, Some(&command)).unwrap_err();
        assert!(matches!(err, CinderError::InvalidInput(_)));
        assert!(!dest.exists());
        fs::remove_dir_all(dir).ok();
    }
}
