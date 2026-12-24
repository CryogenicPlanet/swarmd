# How swarmd works, and what was measured

Numbers are from 2026-12-21 and 22, on Linux 6.18 to 7.3. Tests are in `test/`.

## Answer

Many agents can edit **one ordinary directory** at once: Claude sub-agents, Codex, or
both. There are no hooks and the agents know nothing about it. A background daemon,
`swarmd`, merges saves that would otherwise overwrite each other. On its final build it
lost 0 of 22,400 stress edits on btrfs, 0 of 400,000 from 10,000 agents over 12 minutes,
and 4 of 120,000 when 10,000 agents saved at the same instant. ext4 passes the same tests
for lost edits (see "How lost edits are tested").

## How swarmd works

1. **No save disappears unread.** fanotify permission events pause each open until
   swarmd answers, and hand it the file. An in-place writer waits until the previous
   save has been read. The wait restarts whenever the queue moves (`HOLD_MS`, 500 ms;
   2 s at most), and nobody waits for a program that has held the file for longer.
2. **It knows the starting version.** It records which process opened which version. The
   base of a save is a version that process, or its nearest ancestor with a record, was
   let in to. Content only decides between several, as when one process hosts many
   agents. A tool may sit on what it read for 10 minutes. The age of a read is counted
   from when the save was started, so a slow disk or a queue does not make it look old.
3. **It merges** by line and swaps the result in. Two insertions at one spot are both
   kept.
4. **If lines clash, it compares code instead** (`src/layout.rs`; JS/TS, Rust, Go,
   C-family, JSON). A formatter changes every line but no code, so a peer's edit is
   re-applied to the restyled text. A result whose brackets do not close is refused.
   Removing something beside a peer's addition always stays a conflict.
5. **A real clash** leaves conflict markers, and a copy of the refused save in `.git/swarmd/`.
6. **Crowds are let go together** (next section).
7. **Undo is obeyed.** Saving exactly an older version wins, unless the writer never saw
   the newest. This covers `git checkout`, `git stash` and an agent undoing itself.

8. **Old versions take little memory** (`src/pack.rs`, `src/lz4.rs`). Somebody may save from any
   version of the last 10 minutes, but hardly anybody does. A version that is no longer current is
   kept as what differs from the next one, mostly a few bytes. Each file's current version stays in
   memory (never on the spill disk): actively edited files stay plain up to 16 MB / 30 s, and a
   background thread ("old") LZ4-compresses quiet ones in memory so merging does not wait for
   compression. Only rare large non-head deltas (> 512 B) or chain-length anchors (every 32
   versions) go to a nameless file in `.git/swarmd/`, which disappears with the daemon. If the disk
   is full or stands still, those stay in memory too; if an old spilled version cannot be read back,
   the log says `unreadable` and the merge falls back to the remaining versions while the current
   text in memory keeps every peer's edit intact. Only the texts are packed: who read what, and how
   a base is chosen, does not know about it.
9. **A read costs about 50 bytes** (`BigReads`). Every type check and test run reads the whole
   project, so most reads are of files nobody ever saves. The index of readers by process is made
   when the first save asks for it, and dropped when none did for 15 seconds. Past 10,000 reads,
   those of commands that ended over a minute ago are folded into one for whoever ran them
   (`fold_ended`). It answers what a save can still ask: when the agent last read this version,
   itself or through a command, and how often. Reads of a command stay its own while a process it
   started still runs. One difference remains: a folded read lasts as long as the newest one in it.
10. **A clean stop** (`Stop`) on SIGTERM, SIGINT and SIGHUP. Opens that only read start new work, so they wait. Saves of
   what was read before still go through. When nobody has a file open for writing and nothing happened for 100 ms, all
   is merged and swarmd exits. Linux then lets in those who waited, and they read the merged text. It waits at most
   3 seconds for a program that keeps a file open, and at most 8 in all.
11. **`swarmd alert`** waits for a lock on `.git/swarmd/on` that the daemon holds as long as it lives. Linux drops the
   lock however the daemon ends. The note `stopped` tells a clean stop from a kill.

Create, delete, rename and mkdir are left to the filesystem. Only the daemon needs
privilege (`CAP_SYS_ADMIN`, and `CAP_SYS_PTRACE` to see which files a program has open).

## Thousands of agents

Every program that opens a file waits for swarmd's answer. For each single answer, Linux wakes every program that waits on
the same fanotify group (`wake_up(&access_waitq)`), and those without an answer go back to sleep. A thousand answers to a
thousand waiting programs are a million wake-ups. That takes about a second, and by then all of them wait with their next
file. So a crowd that has formed once, for whatever reason, never goes away.

Two things keep crowds short:

- **Files are spread over 32 groups** by their number, and only new files go to the group of the whole tree.
- **Several threads answer at once** (`allow_all`), if 64 or more programs wait. An answer counts from before the waking.
  So while the first thread wakes everybody, the others have answered already, and all of those can go on. With one
  thread, 2,500 programs with an open each kept waiting after swarmd had stood still for 3 seconds. With 4 or 16 threads
  they were through in a second.

Until 0.1.0-alpha.2, swarmd replaced a group instead when more than 256 waited on it, because **closing** a group lets
everybody in it go with one wake-up. But it could then miss who had a file open, and edits were lost. That is gone.

What did not help: answering in bursts from one thread, and a higher priority for it. The other CPUs put programs back in
the queue as fast as one thread wakes them.

`crowd.sh`, 10,000 agents in one process, 2,500 files, two edits each without a pause, on a desktop with 16 threads and
btrfs. Two runs each:

| all at once | 0.1.0-alpha.2 | fixed |
|---|---:|---:|
| new file under the old name | 51 s and 25 s, 0 lost of 40,000 | 5 s and 5 s, 0 lost of 40,000 |
| written in place | 53 s and 40 s, 11 and 1 lost of 20,000 | 4 s and 4 s, 0 lost of 40,000 |

These older numbers are from builds that replaced groups, or had no answer to crowds at all.
`crowd.sh`, 10,000 agents in one process, 2,500 files in one directory, all at once:

| build | btrfs | ext4 |
|---|---|---|
| before | not run | stuck, stopped after 4 min |
| groups replaced | 0 lost of 20,000, in 7 to 9 s | 1 to 10,323 lost of 20,000 |
| final: read age from the start of the save, any queue discounted | 4, 0, 0, 0 lost of 20,000 | 0 lost of 160,000 (8 runs) |

Plain folder, same load, btrfs: 14,053 lost of 20,000. At one save per agent every 15 s
it loses 17 of 30,000; swarmd lost 0 of 400,000 on btrfs (145 s of CPU, 1.4 GB peak) and,
one build earlier, 1 of 400,000 on ext4.

The final build queues for the folder's lock like every program. If its own swap takes
over 50 ms, it stops trusting how old reads look. Before that, ext4 runs lost up to 4,538.

## Four ways to run 24 agents

Express 4.21.2, the same 24 jobs, one process each, `claude/ways.sh`. One number per run.

| | Claude Code | lost of 91 | Codex | lost of 91 |
|---|---|---|---|---|
| one at a time | 5:22, 5:24 | 0, 0 | 8:37, 11:43 | 0, 0 |
| worktrees, then merge | 2:42, 2:53 | 0, 0 | 3:28, 2:57 | 0, 0 |
| plain folder | 0:36, 0:28, 0:31 | 2, 1, 1 | 0:55, 0:53, 0:43 | 4, 4, 4 |
| swarmd, final build | 0:19, 0:19, 0:20 | 0, 0, 0 | 0:38, 0:35, 0:35 | 0, 0, 0 |

- Every worktree run had 9 conflicts in 24 merges, each resolved by an agent.
- In 2 of 3 plain Claude runs Express no longer started.
- swarmd used 9 to 10 MB and 0.3 to 0.5 s of CPU per run.
- Six runs on an earlier build: 5 complete, one doubled a changelog line.
  Its save was matched to the wrong starting version; fixed in `auto::cost`.
- The second one-at-a-time runs shared the machine with each other.

## Real swarms

Express 4.21.2, btrfs. Codemods with Prettier, hand edits, plugin registrations and two
renames, checked piece by piece by `claude/jobs.js`. One number per run.

| swarm | pieces | lost, plain folder | lost, swarmd |
|---|---:|---|---|
| 24 Claude sub-agents | 91 | 3, 4, 3, 6, 4, 5 | 0, 0, 0, 0, 0 |
| 24 Codex sub-agents | 91 | 1, 1 | 0, 0 |
| 12 Claude + 12 Codex | 91 | 1, 0 | 0, 0 |
| 24 + 24, launched by a lead | 183 | 0, 1, 2 | 0, 0 |
| 24 + 24, all at once | 183 | 7, 3, 8, 6 | 0 in all 8 |

- **The loss is mostly silent:** all 1,288 Express tests passed in every run of this table.
- Codex sub-agents lose less because their lead starts them seconds apart.
- Plain runs include `watch` runs, where swarmd records and changes nothing.
- swarmd runs span several builds of the day; the last three are the final build.
- One run is left out: a lead left over from a killed test wrote into its directory.

### When there is more to merge than one thread can

One thread merges all saves. If more is saved than it can merge, the saves wait, and an agent can come back to a file
before its own last edit is merged. swarmd does not slow anybody down then. It says so: when the news it works on is
more than 5 seconds old, it writes a warning to its log every minute, and `swarmd status` shows how far behind it is.

Where the limit is depends mostly on how the agents run. All runs below have 20,000 agents on 5,000 files. If each wants
to edit every 15 seconds, that is 1,340 edits a second. For 910 and 670 it is every 22 and 30 seconds.

**All agents in one process.** swarmd can't tell them apart, so it compares a save with every version of the file that the
process has read. With 1,340 edits a second, on a 12-thread laptop with btrfs:

| | first late | first lost | memory, minute 5 | CPU, minutes 1 to 5 |
|---|---:|---:|---:|---:|
| 0.1.0-alpha.1 | 441 s | 468 s, and later it hung | 1,459 MB | 231 s |
| 0.1.0-alpha.2 | never | none in 15 min | 317 MB | 154 s |

One run each. From minute 10 on, alpha.2 needs about 50 seconds of processor time a minute here, and no longer more
each minute. Merging is one thread, so not much is left: a bigger load of this kind still falls behind, and then edits
are lost. Lines that were doubled don't count as late here: alpha.1 had 1 of them, and alpha.2 had 9, all within 20
seconds (known gap 7). In 6 repeats of 3 minutes, 3 with each, there were none.

**A process for every 64 agents.** This is what users have: Claude Code runs up to 64 agents in one process. 313
processes on the same laptop, each with 8 threads for its files, that save the way Claude Code does
(`EACH=64 STYLE=claude FORMATTER=1 test/endure.sh`). Files are shared by 16 agents, who are either all in different
processes or all in the same one:

| edits a second wanted | the 16 agents of a file | version | done, a second | lost |
|---:|---|---|---:|---:|
| 670 | apart | alpha.2 | 664 | 0 of 230,158 |
| 670 | together | alpha.2 | 665 | 0 of 230,449 |
| 910 | apart | alpha.2 | 688 | 15 of 305,715 |
| 910 | together | alpha.2 | 741 | 0 of 321,822 |
| 1,340 | apart | alpha.2 | 530 | 2 of 540,669 |
| 1,340 | apart | alpha.1 | 576 | 7 of 216,773 |
| 1,340 | together | alpha.2 | 694 | 10 of 233,284 |
| 1,340 | together | alpha.1 | 624 | 10 of 338,811 |

One run each, 5 to 15 minutes. "Done" is counted from minute 2 on. Up to 57 lines were doubled in each run (known gap 7).

These limits were not real ones. After the first half hour even 500 edits a second got stuck: at minute 72, 573 of
1,544,534 edits were lost. swarmd never forgot who had read a file if another thread closed it, and looking through all of
those reads held everybody up. Each stall made thousands of programs wait, and letting them go again took so long that
they never stopped waiting. With both fixed, the same load on a desktop with 16 threads, files shared by agents in
different processes:

| edits a second wanted | version | minutes | edits | a second | lost | doubled | memory | CPU |
|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 500 | alpha.2 | 60 | 1,363,018 | 379 | 1 | 9 | 1,902 MB | 2,763 s |
| 500 | fixed | 60 | 1,790,587 | 497 | 0 | 0 | 424 MB | 845 s |
| 1,340 | alpha.2 | 8 | 316,570 | 660 | 0 | 20 | 826 MB | 498 s |
| 1,340 | fixed | 8 | 631,118 | 1,315 | 0 | 0 | 567 MB | 277 s |
| 2,860 | alpha.2 | 4 | 178,985 | 746 | 9 | 61 | 560 MB | 301 s |
| 2,860 | fixed | 4 | 677,142 | 2,821 | 0 | 0 | 678 MB | 293 s |

One run each; doubled is the larger of those seen on the way and those left at the end. What limits it now is the one thread that merges: at 2,860 it was 3 seconds behind at the end. How much that
is depends on the machine and the disk. On a server with 8 threads and ext4, merging fell behind at 1,400 saves a second,
with 0.1.0-alpha.2 as well.

**Each edit in a process of its own.** That is the easiest case: a save takes 0.04 ms, and this load a third of a
processor. 600 agents that saved 300 times a second while merging was slowed down to 100 a second didn't find their last
edit yet in about half of the visits, but in the end every edit was there, once.

We tried making programs wait before they read, until merging had caught up, and took it out again. With an edit every 15
seconds from a process of its own and 12 release builds next to it, there was nothing to gain:

| | edits in 10 min each | lost | doubled | memory | CPU |
|---|---:|---:|---:|---:|---:|
| no waiting, 3 runs | 791,274 to 791,462 | 0 | 0 | 679 to 805 MB | 173 to 187 s |
| waiting, 2 runs | 787,700 and 791,185 | 1 (known gap 14) | 0 | 683 and 684 MB | 177 and 196 s |

It did help the 600 agents above, where 0 to 2 visits came too early. But it could also hang the folder: once 480
programs waited forever, and once a read took 90 seconds after swarmd was frozen, where it takes 3 without. A stuck
folder is worse than a late edit.

## Stress tests

32 writers, 4 files, `soak.sh`. The daemon columns are 3 rounds of the final build.

| writers | no daemon | swarmd, btrfs | swarmd, ext4 |
|---|---:|---:|---:|
| rename | 92 / 1,280 | 0 / 1,920 | 0 / 1,920 |
| in place | 82 / 1,280 | 0 / 1,920 | 0 / 1,920 |
| both | 90 / 1,280 | 0 / 1,920 | 0 / 1,920 |
| files renamed meanwhile | 82 / 1,152 | 0 / 1,728 | 0 / 1,728 |
| rename, 300 ms stale | 562 / 640 | 0 / 960 | 0 / 960 |
| in place, 300 ms stale | 562 / 640 | 0 / 960 | 0 / 960 |
| rename, no pause | 536 / 640 | 0 / 960 | 0 / 960 |
| tools of 0.8 s (three kinds) | 1,350 / 1,536 | 0 / 2,304 | 0 / 2,304 |
| tools of 3 s (two kinds) | 452 / 512 | 0 / 768 | 0 / 768 |

- `ugly.sh`: 60,000 files created while 16 agents edit, 0 of 640 lost. After SIGKILL of
  the daemon, agents carry on and lose edits as in a plain folder. git checkout, stash,
  stash pop and an agent's undo all come out right.
- `stall.sh`: the disk freezes for 20 to 450 ms while 8 writers queue per file: 0 lost.
  The build before lost 20 to 23 of 32 from 200 ms up.
- `fmt.sh`: Prettier restyles two whole files again and again under 96 live edits. Plain
  folder: 70 to 73 lost. swarmd: 0 lost, but 2 of 3 runs ended with one conflict, from
  two edits to one line.
- `flat.sh`: no pause at all, 32 writers on 4 files. It used to lose 8 of 30,720: only
  512 old versions were kept per file, fewer than were still being worked from. Now up
  to 8,192: 0 of 51,200 lost, 0 doubled, 0 conflicts (btrfs and ext4).
- `service.sh`: with systemd restarting it, 3 SIGKILLs cost 3 of 1,280 edits, 3 freezes
  106, and opens hang for up to 3.1 s in a freeze.

## Speed and cost

- 256 writers, 5,120 edits, 0 lost. Sustained rate about 1,600 edits/s; a burst of 5,120
  in one second took 2.2 s more to catch up. Memory 27 to 103 MB.
- About 15 µs per open (`cost.sh`, final build). On Express (234 tracked files):
  `git status` 1.05x, `rg` over tracked files 1.33x (6.2 to 8.3 ms), `rg` over all 7,432
  files 1.07x, 400 saves 1.39x. The 3 s test suite shows no measurable change. Idle: 5 MB.
- On a bigger project that adds up, since one thread answers every open: `rg` over the 7,867 tracked files of stdlib took
  124 ms instead of 22 (5.5x), and `git status` 47 instead of 43. That was on a 12-thread laptop with btrfs, the median
  of 15 searches, twice, and alpha.1 and alpha.2 were the same.
- For comparison with the limits below: four Claude Code sessions with about 90 subagents saved 4.2 and 5.9 times a
  second on average in two runs, and 92 times in the busiest second. About a third of that were temporary files.
- Watching the opens and closes takes 172 µs per save on btrfs, down from 567, and 155 µs on ext4, down from 554
  (64 agents, 200 files, 8 file threads, means of 6 and 4 paired runs). In that test the thread that does it was busy
  24% of the time on btrfs, down from 67%.
- Docker: the daemon's container needs `--pid=host`. Without it, in-place writers lost 5
  of 640. Measured one build before the formatter work.

## Known gaps

1. Different edits to one line leave conflict markers, and the file does not run until
   someone resolves them.
2. A clean merge can still be wrong code.
3. The service that restarts the daemon (`service/`) is tested but not installed.
4. A tool run that changes many files lands one file at a time.
5. An agent saves a file exactly as it read it, while others in the same program have changed that file since. The first
   time this happens in a program, swarmd can take it for an undo and remove their changes: nothing has shown yet that
   this program saves from old text. In random tests where 20% of all saves changed nothing, 10 of 7,736 edits were lost
   this way, down from 1,836. Programs that each run as their own process are not affected.
6. Files over 8 MB (at 15 MB edits were lost) and binary files are not merged. In Bun (83,905 code files) two are
   larger, a copy of SQLite and a generated test file, and in esbuild none. Python, YAML and Markdown get the
   line merge only, because there layout is meaning.
7. An agent that adds a line and then changes it can end up with both. It looks the same as two agents of one process
   that each add a line there, and swarmd rather keeps a line too many than loses one. It can tell the two apart in a
   program that reads a file again right before it saves, as Claude Code does. Which thread did the reading would not
   settle it: in Node, all agents of a program can share one. What is left are programs that hold on to what they read,
   the first 8 saves of a program if they come less than half a second apart, and the 10 seconds after swarmd was held up
   for 0.1 seconds or more: what programs read then looks older than it is. The other way
   around, a line can be lost in a program that has always read right before it saved, if one of its agents then saves
   an old text over a peer's line just after somebody read the file.
   In five 2-minute runs of 5,000 agents in 79 programs that did this in one of eight visits, 10 of 188,000 edits were
   lost, and 25 with 0.1.0-alpha.1. An agent can't do it with Claude Code's own edit tool, and a formatter runs as a
   program of its own.
8. A file handed to another program and held open for more than 10 minutes counts as read afresh when it closes.
9. If swarmd itself is killed (`kill -9`, or out of memory), saves that it has read but not yet merged can be lost, and
   it forgets who read what. `swarmd alert` says which files were saved around that moment. A clean stop loses nothing
   that was saved before it, but nobody merges what comes after.
10. A file is moved, and then somebody saves an edit of it under its old name. As in a git merge, the edit goes into the
    moved file, up to 10 minutes later, also if a new file such as `export * from './new'` has the old name by now. If
    the file at the old name still has nearly the same text (made by `cp`, by `sed` from a temp file, by `git checkout`,
    or next to a backup), nothing counts as moved, and the edit goes there. A text of which less than half is the old
    one is a new file. swarmd can be wrong in two ways. A new file that an agent writes as a near copy of the old one
    goes into the moved file, if that agent had read the old one. And if a program makes a folder and writes into it in
    the same instant, swarmd cannot tell who wrote the file, so an edit can stay there next to the moved file.
11. **A program that opens, writes, and closes a file as separate jobs on a small thread pool can lose edits and slow
    down.** Its threads all wait in `open` while the files they should close stay open. Node's `createWriteStream` and
    `fs.promises.open` work this way. With 4 threads and 32 saves to 4 files, swarmd lost 12 to 22 of them in about 3
    seconds, and a plain folder lost 24 in a few milliseconds. In a larger test swarmd lost 14 to 21 of 128 edits and a
    plain folder 15 to 18, and swarmd left more files empty for a moment. Programs that do the three steps in one job,
    such as Node's `writeFile`, or that save by rename, as Claude Code does, lost none.
12. Two agents inside one program, such as two Claude Code sub-agents, change the same line. If any agent of that
    program has read the first change before the second is saved, the second replaces it and leaves no conflict. To
    swarmd that looks the same as one agent changing its own line again. Agents that run as programs of their own get
    a conflict. Claude Code's Edit tool reads the file again right before it saves and refuses if the line has changed,
    which leaves only a moment for this.
13. Thousands of agents inside one program. swarmd can't tell them apart, so a save may be made from any version of the
    file that the program has read, and it compares them all. 20,000 agents in one process that save 1,340 times a second
    nearly fill the one thread that merges. Above that, swarmd falls behind for good, and edits are lost.

## How lost edits are tested

`test/pool.sh` runs 64 agents on 200 files with Claude Code's way of saving (traced: 8 threads shared by all
sub-agents, a temp file, `fsync`, then a rename), with plain renames, and with writes in place mixed in. Each also runs
while two other programs keep reading `/proc/<pid>/fd`. In 60 rounds on
each, builds of 2026-12-22 lost 0 of 614,400 edits on btrfs and 0 of 614,400 on ext4.

`test/old_reads.py` runs many agents in one program that think for seconds between reading and saving, up to 1,000 of
them on 8 file threads. `test/claude/own_line.sh` runs the real Claude Code with 6 subagents that keep changing their
own lines; the model is a script, so it costs nothing. `test/append_format.sh` runs agents that add to one file with
`>>` next to formatters that rewrite all of it. In 25-second runs with 8 to 60 agents, it lost and doubled 0 of 5,619
blocks on btrfs and 0 of 5,135 on ext4. The build before lost 32 of 1,740 on ext4, and a plain folder lost 1,690 of
1,906.

`test/chaos.sh` needs a build with `--features chaos`. That build throws away finished saves at random, before swarmd
has handled them, to test the net that catches them. On ext4 it threw away about 24,300 saves in 245,760 edits, up to
1 in 3, and lost none. The merged build lost none of 40,960 on each file system with 1 in 10 thrown away.
Builds before the fix for old reads lost 93 and 100 of 10,240 on a machine that was also overloaded, with 1 in 3 thrown
away.

`test/overload.py` needs that build too. In `slow`, 600 agents save up to three times as fast as swarmd can merge, and in
`stall`, 250 agents write in place while merging stands still for 0.3 of every second.

`test/hiccup.py` stops swarmd twice for 3 seconds while 20,000 agents in 313 programs save 1,500 times a second. swarmd
must return to normal by itself, with no edit lost. On a desktop with 16 threads, 0.1.0-alpha.2 made 35,000,
40,000 and 52,000 edits in that minute, and the build that fixed it about 70,200 in each of 5 runs. It needs room for
25,000 threads, and a machine that could merge faster than that: after a hiccup there has to be something left to catch up
with.

A build with `--features checked` works out many answers twice, the fast way and the slow way, and logs a line with
`CHECK` when they differ. `test/pool.sh`, `test/chaos.sh`, `test/soak.sh`, and `test/endure.sh` count those lines, fail
on any, and keep the logs.

## Next steps

1. Spread merging over several cores: with 10,000 agents one thread does all of it.
2. Run the project's own checks after merges, and start an agent if they fail.
3. Install the service, then the Docker image and Omarchy package.
4. Python-aware formatting (Black, Ruff).

## Tried and dropped

- **A directory per agent** (copies, overlayfs, FUSE): sub-agents share one process and
  one working directory, so there is nothing to tell them apart by.
- **Tool hooks** to mark when an agent starts and ends an edit: agents had to be set up.
- **Guessing the starting version from content alone:** loses edits when two versions are
  equally close. Which process opened which version decides now.
