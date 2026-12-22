# Changelog

## Unreleased

Known issues: a save can still undo others' edits if its program had the file open for writing for over 10 seconds, and under heavy load an edit can get lost in a file that is renamed back and forth while others save it.

- Fixed a save lost when another program held a copy of the open file, as a child process does until it starts.
- An agent no longer waits seconds for a file whose writer has left it. Added `test/copied.py`.
- The daemon also needs `CAP_SYS_PTRACE` for this. It says so at the start if it is missing, and the Docker examples add it.
- Fixed a peer's edit lost when a file made less than 30 seconds ago was renamed.
- Fixed edits lost, doubled or in conflict when the disk stood still for seconds under many writers. Added `test/disk.sh`.
- Fixed an agent's old line staying next to its new one after the machine had been stuck.
- Fixed a save lost when its file was replaced before swarmd had heard of it.
- A program that has a file open is only taken for one that keeps it open, like a log, once it is found at rest.
- Fixed a doubled line when an agent that writes in place changes a line it had changed before.
- Conflict markers no longer run into the text of a file without a final newline.
- `service/resolve.sh` also resolves files with a space in their name.
- Fixed a conflict that merged silently when a file had a line of seven `=`, such as under a title.
- Two agents that change neighbouring lines, such as two rows of a table, no longer cause a conflict.
- Added a skill that tells agents swarmd is on, so they split work without fear of overwriting.
- The skill now splits a job into many small shares that agents take from a list, so nobody waits for another agent.
- Fixed many edits lost at once when a file was renamed back and forth while others saved it.
- Fixed edits lost when a program waited more than two seconds before it could save.
- Fixed edits lost when a program kept a file open for reading, or read it while another wrote.
- Fixed a new file, made and deleted under a renamed file's old name, that overwrote the renamed file.
- Fixed programs that could hang for good when the daemon was killed.
- Fixed a file that could disappear when it was renamed and renamed back during other saves.
- Fixed edits lost when two renames overlapped, or when a file was renamed while others saved it.
- Fixed Vim, Emacs, `sed -i.bak` and `perl -i` saves that lost the file or a peer's edit.
- A file that is deleted and made again keeps its history for 10 seconds.
- Merging now runs before the programs whose saves it merges, and picks the starting version faster.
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
