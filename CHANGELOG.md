# Changelog

## 2.0.1 - 2026-12-29

- Updated vulnerable dependencies: `curve25519-dalek` 5.1, `ed25519-dalek`
  3.0, `serde_json` 1.0.157, `zip` 9.10, `zstd` 0.13.6/0.14.6,
  `zstd-safe` 8.5, `zbus` 5.19.2, `url` 2.5.9, `rustix` 1.1.6, and
  `ctutils` 0.4.9.
- Hardened CI and release workflows: locked dependency installs, a blocking
  RustSec audit in both workflows, read-only tokens on build jobs, and no
  in-CI lockfile mutation.
- Fixed macOS backup test path canonicalization and Linux clippy warnings.

## 2.0.0 - 2026-12-29

- Added optional Reed-Solomon recovery records (`--recovery-record`) stored in
  a `.crec` sidecar, plus `cinder repair` to reconstruct damaged or missing
  blocks and verify the rebuilt archive digest.
- Added self-extracting archives: `cinder sfx` embeds a native archive in a
  standalone executable that extracts with no installed archiver.
- Added OS-keychain passphrase storage (`cinder passwd`, `CINDER_KEYCHAIN_ENTRY`)
  for Windows DPAPI, macOS Keychain, and Linux Secret Service.
- Added an external malware scanner hook (`--scanner`, `CINDER_SCANNER`) that
  scans extracted files before they are finalized.
- Added backup jobs with timestamped full/delta snapshots, `keep_last` and
  `keep_days` retention, delta rebasing, a GUI Backup dialog, and the
  `cinder backup-schedule` CLI command.
- Added gettext `.po` localization (`locales/en.po`, `es.po`, `de.po`) and
  macOS Finder Quick Action / Linux Nautilus and Dolphin integration scripts.
- Added a reproducible Cinder vs 7-Zip vs WinRAR comparison suite for Silesia
  and Canterbury corpora under `benchmarks/`.
- Updated README, architecture, benchmark docs, and package versions to 2.0.0.

## 1.0.0 - 2026-10-19

- Added file and archive right-click actions, multi-item drag/drop, grouped
  archive extraction, and per-user Windows Explorer menus.
- Added multi-file and multi-folder archive creation with duplicate path checks.
- Made archive replacement explicit and grouped extraction collision-safe.
- Converted the supplied logo into a valid PNG and embedded a multi-size Windows
  icon from the same asset.
- Added bounded, reproducible compression worker control with `--threads`.
- Added release-ready CI and desktop artifact workflows.
- Added detailed README, architecture, performance, security, and mobile
  packaging documentation.
- Separated desktop file dialogs from the future mobile shell boundary.
- Supports RAR 1.3 through RAR 7.0 creation, modern and legacy split RAR
  extraction, and tested multi-volume RAR sets.
