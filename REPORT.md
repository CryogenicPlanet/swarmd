# Memory: report

Branch `memory`, on `fixes` 66023b1. Not pushed, `main` c2da8a0 not merged. Replaces the report on gate 497ac26.

**10,000 agents: 694 MB -> 138 MB after 2 minutes, one round, on the build before the tip. The tip is not measured there.**
**Not ready to merge: `disk.sh` loses edits on this branch. It does on the base too, so the comparison means little until that bug is fixed.**

## What it does

- An old version is kept as what differs from the next one. Whole texts go to a nameless file in `.git/swarmd/`.
- A thread of its own ("old") writes that file. What was read or saved in the last 60 s stays in memory, up to 32 MB.
- A text that cannot be read back no longer stops the daemon.
- `infer`, `has_read` and `trim` keep their rules. No new dependency.

## Commits since the merge of `next`

| | |
|---|---|
| 9f2225c, b2dc908 | merges of `next` and `fixes` |
| 1df0053 | old versions are written by a thread of their own. handle() per save did not get faster |
| b7084d5 | texts likely to be needed stay in memory, opening a file fetches its text, read errors are survived |
| 149ec42 | bench `readers`: many programs that read the same few files |
| 17fd6b4 | a text is written once it is quiet, not at each save. No measured effect on lost edits |
| last | this report, DESIGN |

# Handover

Builds: `fx` = `fixes` 66023b1, `m2` = 1df0053 (on `next`), `n1` = b7084d5, `n2` = 17fd6b4 (the code of the tip),
`n0` = `n2` that never writes old texts to disk. "Timing box" is the one with `bench.lock`, "3-core box" the one with `heavy.lock`.

## Numbers

Timing box, under the lock.

| | base | branch | build, scale |
|---|---:|---:|---|
| 10,000 agents, 40,000 files, at the end | 694 MB | 138 MB (peak 161) | fx / n1, 2 min, pause 15, **1 round** |
| same | 693-694 MB | 92-95 MB (peak 99-103) | `next` / m2, 3 alternating rounds |
| nobody editing, 40,000 files | 252 MB | 27 MB (31 in the run above) | fx / n1, 1 round |
| nobody editing, 10,000 files | 65 MB | 9.7 MB | fx / n1, 1 round |
| handle() per save | 34.8-40.3 us | 44.3-49.7 us | fx / n1, 100,000 saves, 3 alternating rounds |
| one sweep | 1.9-2.1 ms | 1.9-2.2 ms | same runs |
| daemon CPU, 2 min | 42 s | 53 s | fx / n1, the 10,000-agent run |
| disk used by old texts | 0 | 267 MB | n1, the 10,000-agent run |

- n1 uses more than m2 because of the 32 MB kept in memory. n2 should be near n1. **Not measured.**
- Per agent or per file was asked for and is not worked out for this base.
- In that run n1 read 27,423 texts back for 77,170 saves. All were in the page cache, none waited for the disk.
  `SWARM_COUNT=1` prints both counts. `disk.sh` must pass it on (its `sudo env` line); only my copies do.
- The page cache holds those texts too, so RSS alone flatters us. The README must say so.

## Checks

On the tip's code (n2): `RUNS=200 cargo test --release` 124+6 pass; `disk.sh` as below. **Nothing else.**

| not run on n2 | last run |
|---|---|
| `RUNS=2000`, `pairs --ignored` | 149ec42: 123+6 pass, pairs pass |
| `table.sh` | n1: 0 lost, 3 rounds |
| 10,000 agents | n1: 0 lost, 0 doubled, final check 0 wrong, 1 round |
| `endure 1000 4000 1 2`, `git.sh`, `editors.sh`, `soak.sh`, `copied.py` | 9f2225c, before `fixes`: all passed; endure 0 lost, 0 doubled, final check 4 and 2 of 4,000 wrong, no base beside it |
| `busy.py`, `held.py`, `noted.py` | never on this branch |
| mutations | 9f2225c: 4 of 4 caught. None tried on the code since |

### disk.sh: 2000 agents, 500 files, 1 min, 3 s stalls, `SWARM_DEBUG=1`

Lost edits, and in brackets how often the gate let somebody in beside a writer. The order of the builds changed each round.

| round | fx | n1 | n0 | n2 |
|---|---:|---:|---:|---:|
| timing box 1 | 8 (86) | 0 (38) | 0 (32) | 0 (59) |
| 2 | 0 (122) | 0 (34) | 0 (20) | 0 (55) |
| 3 | 2 (43) | 0 (111) | 2 (119) | 6 (92) |
| 4 | 0 (111) | 0 (18) | 0 (47) | 1 (21) |
| 3-core box 1 | queued | 7 (258) | 0 (238) | 0 (139) |

- The base loses edits too, and so does the build that writes no old texts to disk. So this does not show the old-text file to be the cause.
- **The bracket count does not predict losses**: 122 without one, 21 with one. I told the lead it did, after five runs. That was wrong.
- Before this, without debug: branch builds lost edits in 6 of 14 runs, bases in 1 of 7 (I had told the lead 6 of 11). Together that does not
  clear the branch: it may still make the bug more likely.

### The traced run (n1, lost 2, doubled 2)

`~/swarmd-memory-lead/fin-scratch/keep1/swarmd/trace.jsonl` on the 3-core box, with `log` and the conflict file beside it,
and `../hunt1.txt` with what endure printed. Leave it there. `~/swarmd-memory-lead/k/look3.py <trace> <log> <file> <from s> <to s>` prints a file's versions.

Lost edits. Neither is in any version of its file. Both agents write in place. When they saved is not recorded;
the window is where the rest of their group saved, after the first stall.

| | f393.rs | f185.rs |
|---|---|---|
| lost | agent 348, edit 1 (`E348-1`), noticed at 52.2 s | agent 796, edit 1 (`E796-1`), noticed at 57.3 s |
| likely window | versions 4263 to 7858, 12.4 to 14.1 s | versions 4390 to 7614, 12.5 to 13.9 s |
| several in-place saves on one old inode | 262396: versions 6688, 6726, 6812, 6853, 6920 within 22 ms by mtime | 262718: versions 6820, 6861, 6891 within 7 ms by mtime, all base 4148 |
| first version with the agent's next edit | 30938 (`E348-2`) | 33645 (`E796-2`) |

The save read with length 0 is in a third file, f305.rs. It explains the doubled edits and the conflict, not the two losses:

- 22348: saved, inode 262217, 5,071 bytes, mtime ...746.620146850.
- **22350: saved, same inode and same mtime, 0 bytes**, base 22349. The next writer had truncated it, I think.
- 22351: the empty text is published as a merge.
- 22352: next save on that inode (`E1076-2`), base 17321. 22353: clash, base 22351, both texts kept.
- `E576-1` and `E1201-1` are there twice from then on.

My reading, not proven: writers on one old inode truncate each other before the daemon has read the save.

## 4,096 readers per version

Comes with `fixes`, not from this branch. Programs that all read the same 4 files, 3 rounds, on the 3-core box (one run each: use the ratio only):

| programs | fixes | this branch | `fixes` with the old limit of 64 |
|---:|---:|---:|---:|
| 1,000 | 1.9 us per open | 2.1 us | |
| 4,000 | 7.3 us | 8.3 us | |
| 10,000 | 22.9 us | 14.6 us | 0.5 us |

- The list is searched from the start at each open, so the cost grows with the readers. A save went from 17 to 88 us at 10,000.
- Memory is no problem: 5 MB more. A map by process beside the list should fix the time. Not tried.

## Risks of the thread that writes

1. **The merge thread can still wait for the disk.** If a text is neither in memory nor in the page cache, `Slot::get` reads it itself. 0 times so far, but no test had memory pressure.
2. The same thread fetches texts for people who open a file. While it is stuck writing, nobody fetches, and risk 1 grows.
3. While the disk stands still, memory grows without a limit. That was the decision.
4. After a failed write it sleeps 9 s. If the thread dies, texts stay in memory for good and nothing says so.
5. If the *current* text cannot be read back, `mend` forgets that version. A save from an older one can then take away peers' edits, although the file itself still has them. Reading the file there would be better. The test allows this loss.
6. The `unreadable` path is tested with one spoiled text, not with a disk that returns errors.

## Left to do, in order

1. Fix the stalled-disk bug (branch `stall`), then merge that and `main` c2da8a0 here.
2. All checks from the brief on the result, and `busy.py`, `held.py`, `noted.py`, `copied.py`.
3. `disk.sh`, three alternating rounds against the new base, without debug. Then `endure 1000 4000 1 2` with the base beside it.
4. 10,000 agents and nobody editing, three alternating rounds.
5. Risk 5, with a test that a peer's edit survives. Break the new code on purpose and see the tests fail.
6. README: memory, and beside it the disk (about 1.2 times the text, up to one extra write per save) and the page cache. CHANGELOG. The README still says 1.3 GB.
7. handle() costs 10 us more per save than the base. I did not find out what it is.

## Where the output is

- Timing box, `/workspace/swarmd-memory-lead-gate/k/`: `why.txt` (four builds, finished), `final-n1/{disk,pair,short}.txt` (fx against n1, stopped after round 1; `short.txt` has handle(), table.sh and idle), `pair[1-3].txt` (m2). Binaries in `d-<build>/swarmd`.
- 3-core box, `~/swarmd-memory-lead/k/`: `why.txt` (stopped after three runs; one `fx` run was still queued and will add its line), `full3.txt` (RUNS=2000). Binaries in `d-<build>/swarmd`.
- `k/why.sh` on both runs the four-way comparison, `k/final.sh` on the timing box all final numbers.
