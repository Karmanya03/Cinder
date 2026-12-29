//! OS-keychain-backed passphrase storage for `CINDER_PASSPHRASE`.
//!
//! * Windows: DPAPI-encrypted per-user file under `%APPDATA%\Cinder\secrets`.
//! * macOS: Keychain via the `security` command.
//! * Linux: Secret Service via `secret-tool` (libsecret).
//!
//! Passphrases are passed to helper processes over standard input where the
//! platform allows it, so they do not appear in shell history.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

fn validate_account(account: &str) -> Result<()> {
    if account.is_empty()
        || account.len() > 128
        || !account
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        bail!("account name must be 1-128 characters of letters, digits, '.', '_' or '-'");
    }
    Ok(())
}

/// Store `passphrase` under `account` in the OS keychain.
pub fn set(account: &str, passphrase: &str) -> Result<()> {
    validate_account(account)?;
    if passphrase.is_empty() {
        bail!("passphrase must not be empty");
    }
    platform_set(account, passphrase)
}

/// Read the passphrase stored under `account`.
pub fn get(account: &str) -> Result<String> {
    validate_account(account)?;
    platform_get(account)
}

/// Remove the stored passphrase.
pub fn remove(account: &str) -> Result<()> {
    validate_account(account)?;
    platform_remove(account)
}

#[cfg(windows)]
fn secret_file(account: &str) -> Result<PathBuf> {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Cinder").join("secrets");
    std::fs::create_dir_all(&dir)?;
    Ok(dir.join(format!("{account}.key")))
}

#[cfg(windows)]
fn platform_set(account: &str, passphrase: &str) -> Result<()> {
    let path = secret_file(account)?;
    let script = "$ErrorActionPreference='Stop'; $pw=[Console]::In.ReadToEnd(); \
$sec=ConvertTo-SecureString $pw -AsPlainText -Force; \
$cipher=ConvertFrom-SecureString $sec; \
[IO.File]::WriteAllText($env:CINDER_SECRET_PATH,$cipher)";
    let mut child = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("CINDER_SECRET_PATH", &path)
        .stdin(Stdio::piped())
        .spawn()
        .context("unable to run PowerShell for Windows DPAPI storage")?;
    child
        .stdin
        .as_mut()
        .context("PowerShell stdin unavailable")?
        .write_all(passphrase.as_bytes())?;
    let status = child.wait()?;
    if !status.success() {
        bail!("Windows DPAPI storage failed with status {status}");
    }
    Ok(())
}

#[cfg(windows)]
fn platform_get(account: &str) -> Result<String> {
    let path = secret_file(account)?;
    if !path.exists() {
        bail!("no keychain entry named {account}");
    }
    let script = "$ErrorActionPreference='Stop'; \
$cipher=Get-Content -Raw -LiteralPath $env:CINDER_SECRET_PATH; \
$sec=ConvertTo-SecureString $cipher; \
$b=[Runtime.InteropServices.Marshal]::SecureStringToBSTR($sec); \
try { [Console]::Out.Write([Runtime.InteropServices.Marshal]::PtrToStringBSTR($b)) } \
finally { [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($b) }";
    let output = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .env("CINDER_SECRET_PATH", &path)
        .output()
        .context("unable to run PowerShell for Windows DPAPI retrieval")?;
    if !output.status.success() {
        bail!("Windows DPAPI retrieval failed");
    }
    Ok(String::from_utf8(output.stdout)?)
}

#[cfg(windows)]
fn platform_remove(account: &str) -> Result<()> {
    let path = secret_file(account)?;
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn platform_set(account: &str, passphrase: &str) -> Result<()> {
    let status = Command::new("security")
        .args([
            "add-generic-password",
            "-U",
            "-a",
            account,
            "-s",
            "cinder",
            "-w",
            passphrase,
        ])
        .status()
        .context("unable to run macOS security command")?;
    if !status.success() {
        bail!("macOS Keychain rejected the entry");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn platform_get(account: &str) -> Result<String> {
    let output = Command::new("security")
        .args(["find-generic-password", "-a", account, "-s", "cinder", "-w"])
        .output()
        .context("unable to run macOS security command")?;
    if !output.status.success() {
        bail!("no keychain entry named {account}");
    }
    let mut secret = String::from_utf8(output.stdout)?;
    while secret.ends_with(['\n', '\r']) {
        secret.pop();
    }
    Ok(secret)
}

#[cfg(target_os = "macos")]
fn platform_remove(account: &str) -> Result<()> {
    let status = Command::new("security")
        .args(["delete-generic-password", "-a", account, "-s", "cinder"])
        .status()
        .context("unable to run macOS security command")?;
    if !status.success() {
        bail!("no keychain entry named {account}");
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_set(account: &str, passphrase: &str) -> Result<()> {
    let mut child = Command::new("secret-tool")
        .args([
            "store",
            "--label",
            &format!("Cinder archive passphrase ({account})"),
            "service",
            "cinder",
            "account",
            account,
        ])
        .stdin(Stdio::piped())
        .spawn()
        .context("unable to run secret-tool; install libsecret-tools")?;
    child
        .stdin
        .as_mut()
        .context("secret-tool stdin unavailable")?
        .write_all(passphrase.as_bytes())?;
    let status = child.wait()?;
    if !status.success() {
        bail!("secret-tool failed to store the passphrase");
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_get(account: &str) -> Result<String> {
    let output = Command::new("secret-tool")
        .args(["lookup", "service", "cinder", "account", account])
        .output()
        .context("unable to run secret-tool; install libsecret-tools")?;
    if !output.status.success() {
        bail!("no keychain entry named {account}");
    }
    Ok(String::from_utf8(output.stdout)?)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn platform_remove(account: &str) -> Result<()> {
    let status = Command::new("secret-tool")
        .args(["clear", "service", "cinder", "account", account])
        .status()
        .context("unable to run secret-tool; install libsecret-tools")?;
    if !status.success() {
        bail!("secret-tool failed to remove the passphrase");
    }
    Ok(())
}

#[cfg(not(any(windows, unix)))]
fn platform_set(_account: &str, _passphrase: &str) -> Result<()> {
    bail!("OS keychain storage is not supported on this platform")
}

#[cfg(not(any(windows, unix)))]
fn platform_get(_account: &str) -> Result<String> {
    bail!("OS keychain storage is not supported on this platform")
}

#[cfg(not(any(windows, unix)))]
fn platform_remove(_account: &str) -> Result<()> {
    bail!("OS keychain storage is not supported on this platform")
}
