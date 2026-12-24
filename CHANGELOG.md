# Changelog

## 0.1.0-alpha.3

- Fixed swarmd getting stuck for good under a long, steady load. With 20,000 agents, 64 in each program, it went well for
  24 minutes. Then programs waited seconds for every file, and hundreds of edits were lost. There were two causes:
  - swarmd never forgot who had read a file if another thread closed it than had opened it, as Node and Claude Code do.
    Looking through those reads held everybody up for longer and longer. They also took most of its memory.
  - Once thousands of programs waited, letting them go took over a second, and by then they all waited for their next
    file. Now several threads do that together, and such a crowd is gone in a second.
- An hour of that load now ends with none of 1,790,587 edits lost or doubled, 424 MB instead of 1,902, and a third of the
  processor time. The same machine now takes 2,800 edits a second of this kind for 4 minutes without a loss, where alpha.2
  managed 750 and lost some.
- 10,000 agents that all save at the same moment are done in 5 seconds instead of 25 to 53.
- swarmd no longer replaces its fanotify groups when many programs wait. Edits could be lost while it did, and if it was
  killed at that moment, programs could hang.
- Fewer lines end up twice when an agent changes a line that it has just added. The rule that prevents it was switched off
  most of the time by the first of the two causes above.
- The skill no longer tells agents to avoid git worktrees. It says why they'll rarely need one here.
- `SWARM_PROFILE=1` also shows how many files swarmd takes for open.
- Added `test/hiccup.py`: after swarmd stood still for 3 seconds it must return to normal by itself, with nothing lost.
  Removed `test/old_group.py` and `test/empty_switch.py`, which tested the replacing of groups.

## 0.1.0-alpha.2

- swarmd now says when it can't keep up. If the saves it works on are more than 5 seconds old, it writes a warning to the
  log every minute, and `swarmd status` shows how far behind it is. Before, it said nothing, and `swarmd status` could
  call it down. `docs/DESIGN.md` says what happens above the limit.
- Fixed an edit lost when a save is heard of late. If the program had meanwhile read a newer version, swarmd could take the
  save for a change to that one, and remove what a peer had just written there. A save can't be made from something that
  was first read after it was written, so such versions no longer count.
- Merging a save that brings back an old text no longer looks through every read of the last 10 minutes. With 200,000
  reads on record, 300 such saves took 1.8 seconds, and now a few milliseconds.
- Merging takes less time and memory when many agents share one process. swarmd compares a save with every version the
  process has read, and now each with the one before it, so that only the lines between them count. With 20,000 agents in
  one process, alpha.1 lost edits from minute 8 on and then hung. Now 15 minutes pass without a loss, with 317 MB after 5
  minutes instead of 1,459.
- This doesn't solve overload. More than that in one process is still too much, and with 64 agents in each process, as in
  Claude Code, a laptop takes about 670 edits a second. Above that, a few edits can get lost, as in alpha.1.
  `docs/DESIGN.md` has the numbers.
- `SWARM_PROFILE=1` also shows where memory goes, and how many saves wait to be merged.
- Added `test/overload.py`, and `EACH=64` for `test/endure.sh`: a program for every 64 agents, as with Claude Code.

## 0.1.0-alpha.1

- The first build you can download. Added `swarmd --version`.
- swarmd now stops cleanly on Ctrl-C, `swarmd off`, and `docker stop`. It finishes the saves under way and merges them
  first, in about 0.2 seconds. Before, stopping it in the middle of work lost up to 19 of 1,140 saves. `swarmd off` warns
  you when agents saved in the last minute.
- Added `swarmd alert`, which ends when swarmd does and says what to do. Claude Code tells its agent when a background
  command ends, so the skill has the lead agent start one. Added `test/stop.py`.
- A second swarmd for the same folder now refuses to start.
- Fixed a hang in which no program in the folder got a file open any more, until swarmd was killed. It needed hundreds of
  programs opening files at once, twice in a row, and one of them closing a deleted file at that very moment. We saw it
  once, in a stress test. Added `test/old_group.py`, which hung every time before the fix.
- If merging itself ever hangs, a stop now ends swarmd after 9 seconds, so nobody waits on it forever.
- Fixed memory that grew with every command agents ran. A type check reads the whole project, and swarmd kept each of
  those reads in full: 254 MB in a real run with 21 agents, 268 type checks, and 1,190 files. Those agents' commands,
  done again without the model, now peak at 31 MB. The reads of commands that ended a minute ago are kept once for the
  agent that ran them. Added `test/agents/again.py`, which does a recorded run again.
- Merging into a file that everyone edits takes a twentieth of the work: 1.0 ms per save instead of 20.4 ms, when 24
  agents edit one file of 2,800 lines at once, 1 to 20 lines at a time. The last edit was merged 0.24 seconds after it
  was saved, instead of 5.8. The merged text is the same as before: test builds make each merge both ways and compare.
  Added `test/utf8.py`.
- An edit saved under a file's old name now goes into the moved file also when more than 2 seconds have passed, when the
  whole folder was moved, and when a new file has the old name by now. Before, such an edit replaced the new file.
- Fixed a late save that replaced what a script such as `mv f t; sed ... t > f; rm t` had written.
- Copies, backups, and new files at a moved file's old name now stay as they are. Before, a near copy written within
  2 seconds went into the moved file. Added `test/moved.py`, with 100 cases.
- Fixed edits lost when one program runs many agents and a save comes more than 2 seconds after its read, because the
  agent thinks for long or the saves wait in a queue. swarmd now keeps every read.
  Before, 1,000 agents in one program lost about 90 of 3,000 edits on ext4. Now they lose none. Added
  `test/old_reads.py`.
- Fixed text lost or doubled when agents add to a file with `>>` while others save it, or while a formatter rewrites it.
  swarmd now sees whether a program opened the file to add to it or to replace it, and no longer guesses. Added
  `test/append_format.sh`.
- Fixed an agent's old line staying next to its new one when it changes its own line again. This happened to 6 of 18
  Claude Code agents that did so with pauses of 1 to 5 seconds, and to 13 of 18 while swarmd kept every read but could
  not tell the two cases apart. Now it happens to none of 54. swarmd learns which programs always read a file again
  right before they save it, as Claude Code does. Added `test/claude/own_line.sh`, which runs the real Claude Code
  with a stand-in for the model.
- The skill now tells agents to take a share with a command of its own, to format only their own files, and never to
  delete by line number or from one pattern to another in a shared file. One such `sed` had deleted 400 lines of others.
- Less waiting when many agents save in one folder on btrfs: swarmd no longer fully opens a folder to put a merge in it.
- swarmd needs a third of the memory: 435 MB instead of 1,256 MB with 10,000 agents on 40,000 files for 25 minutes, and
  about 60 MB instead of 249 MB when nothing happens. Old versions are kept as what differs from the next one, and quiet
  files are kept compressed.
- An agent that opens a file right after somebody saved it gets the new text. Before, it could get the text from before
  the merge for a moment: 271 times in those 25 minutes, now 0.
- Fixed saves lost when one thread opens a file and another closes it, as Claude Code's file threads do.
- Fixed saves lost while another program looked through the open files of all processes, as `lsof` and `htop` do.
- Fixed a save lost when swarmd could not tell who made it and another save took its place at once.
- Fixed files emptied on ext4 when a new file got the number of one deleted a moment ago.
- Fixed edits lost with 1,000 or more agents on about 100 files.
- Fixed half a save taken for a whole one when its writer was stuck on a slow disk.
- A finished save that swarmd first skips is now kept and looked at again, so a wrong guess no longer loses it.
- swarmd does less than a third of the work it did for each open and close on btrfs and ext4: 172 µs per save on
  btrfs, down from 567. Added `test/stat_race.py`, `test/empty_switch.py`, and `test/g2_checks.py`.
- The stress tests now fail, and keep their logs, when swarmd's own cross-checks disagree.
- Added `test/demo.py`, which shows the same 12 agents with and without swarmd.
- Added `test/pool.sh`, `test/chaos.sh`, `test/answered.py`, `test/stall_repro.py`, and `test/stuck.py`.
- Fixed two edits to one line of code that could merge into broken code without a conflict. Added `test/order.py`.
- Fixed edits lost when a file was renamed back and forth under heavy load.
- Merging a save takes about 26 µs, down from 105 or more, and no longer slows down as a file's history grows.
- Fixed other agents' edits lost when a program took longer than 10 seconds to write a file, also if it handed the open file to a program it started. Added `test/held.py`.
- Fixed an agent's old line staying next to its new one when a child process closed the file last and swarmd was behind. Added `test/busy.py`.
- Fixed conflict markers in a clean merge when somebody had read the file while another program was writing it. Added `test/noted.py`.
- Fixed edits lost around renames: of files made moments ago, of folders during a save, and when a temp file's name was used again at once.
- Fixed edits lost when more than 64 programs had read the same version, or when a file was replaced long before its writer closed it.
- Fixed a merge that could start from the wrong version in files with mixed line endings.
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
- The skill now has agents check their own shares against the files, run the checks of the whole project while others still work, and take the small shares last. There is one skill now. The test variants are gone.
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
