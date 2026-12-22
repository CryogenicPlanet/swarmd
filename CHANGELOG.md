# Changelog

## Unreleased

- Added a setup script for one persistent exe.dev VM.
- Documented how to run many agents in one folder and control swarmd over SSH.
- Added `swarmd on` and `off` to manage one systemd service per folder.
- Added `swarmd log` to read or follow merge and conflict reports.
- Added an Omarchy 4 panel, a “Swarm this folder” menu entry and an Arch package.
- Added `swarmd status` with recent writers, daily totals, resident memory and JSON output for the desktop.
- Added `swarmd doctor` to check Linux file events, folder access, the filesystem and limits.
- Added a static Docker image and Compose examples for a sidecar, a host daemon and a shared container.
- Explained how to grant `CAP_SYS_ADMIN` when Linux denies the daemon access to fanotify.
- Added tests for service commands, status, log rotation and the Omarchy panel.
- Declared the documented Rust 1.85 minimum and cleared Clippy warnings.
