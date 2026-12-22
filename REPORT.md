# scale2: raising the merge-thread ceiling (branch `scale2`, from `scale` e484f94 + `gate2` 2f0e4a9)

The sections are in the order of the work, newest findings first after this line. `scale2` raises the single-thread merge ceiling without changing `gate()` admission rules. Further integration with `perf-next` (`tools-live`, `lines`, unwatched `.git/swarmd/new`) continues on branch `scale3`.

## Summary of `scale2` (`4e43f06`..`270404b`)

| commit | what | effect |
|---|---|---|
| `4e43f06` | Merge `gate2` (`2f0e4a9`) into `scale2` | Baseline + handover suite green |
| `6f1e629` + `3ec65cd` | `lines::splice_merge` (streaming 32-byte prefix skip + stack Bloom filter) + `layout::neutral_splice` (with `ad61deb` trailing-backslash fix & 50k random tests) + zero-copy `Cow` `unhide()` | `three` drops from 161–171 µs → 12–32 µs (100% fast-path hits on 241-line files; verified by `checked()` across 178k+ live merges with 0 mismatches) |
| `0071775` | Per-file batch coalescing (`handle_batch` / `handle_one`, `SWARM_BATCH=8192`, `SWARM_BATCH_MS=50`), version-id stamp verification in `put_disk`, `PUT-FAILED` retry in `sweep()` + `conflict-*` fallback | Coalesces 30–38% of `put()`s on hot 100-file bursts (50k saves settle in 2.3–4.8 s vs `NEVER_QUIET` on `gate2` and pre-batch); 0 overhead on 1-save-per-file batches |
| `1402d00` + `89ea097` | Per-history `Hist::by_pid` (`VidList::One/Many`) + `StampOwners::One/Many` with eviction pruning (`prune_below`) and `checked()` vs both `newest(up)` and `all(up)`; bounded `sync_channel(64)` background `unlink` thread | `infer_seen` drops 12–34x (101 µs → 3.0 µs at 100 files; 17 µs → 1.45 µs at 1,000 files, 100% hits); `sweep_max` drops 20–40x (235–362 ms → 7.5–12 ms on btrfs) |
| `270404b` | Safe `Core::sweep_staging()` after `adopt()` (never deletes unique `w<N>`; moves them to `.git/swarmd/left-<ts>/` and logs one `LEFTOVER` line), `replace_displaced()` inode check, and `test/leftover.py` | Prevents startup deletion of last-moment edits in displaced `w<N>` files after `kill -9`; `test/leftover.py` fails on `89ea097` and passes on `270404b` |

Remaining merge-thread bottleneck on `scale2`: `stage + swap + put_rest` is now 69–75% of wall time (~167 µs per `put()` on btrfs, ~250 µs on ext4), while all non-`put` work (`infer + three + stat + opened + sweep + log`) totals ~35 µs/save (~28,500 saves/s). Unwatched `.git/swarmd/new` staging from `perf-next` addresses `stage` directly on `scale3`.

## Alternating comparison against `gate2` (`2f0e4a9`): 100, 1,000, 10,000 files and 1 save/file

All rows on the 8-CPU btrfs host, 256-process generator (`PROCS=256 WORKERS=1`), 15 s runs, `SWARM_BATCH_MS=50`, alternating `gate2` vs `scale2` (`0071775` and final `1402d00`/`3ec65cd`).

| workload | build | done /s | lost / doubled / conflicts | settled after | merge p50 / p99 | coalesced | daemon CPU (merge) | CPU / save |
|---|---|---:|---|---|---|---|---|---:|
| 100 files, 4k ag, 60/m | `gate2` | 3,342 / 3,355 | 15,647 / 3,678 / 100 (×2) | `NEVER_QUIET` (>30 s) | n/a | — | 49.3–49.6 s (49.3–49.6 s) | ~985 µs |
| 100 files, 4k ag, 60/m | `6f1e629` (no batch) | 3,344 | 12,284 / 3,332 / 100 | `NEVER_QUIET` (34.0 s behind) | 3.15 s / 33.6 s | 0% | 49.0 s (40.0 s) | ~977 µs |
| 100 files, 4k ag, 60/m | `0071775` (batch) | 3,346 / 3,337 | 0 / 101–491 / 46–99 | 2.3 s / 4.8 s | 41–57 ms / 2.6–5.2 s | 30–38% | 21.0–23.3 s (14.2–16.2 s) | 419–466 µs |
| 100 files, 4k ag, 60/m | `1402d00` (+by_pid/unlink) | 3,345 | **0 / 0 / 0** | 10.2 s | **2.05 ms / 28.7 ms** | 3.4% (not behind) | **18.2 s (9.75 s)** | **363 µs** |
| 1,000 files, 40k ag, 5/m | `gate2` | 3,235 / 3,219 | 0 / 0 / 0 | 16.9 s / 21.7 s | n/a | — | 27.5–31.0 s (27.5–31.0 s) | 567–642 µs |
| 1,000 files, 40k ag, 5/m | `6f1e629` (no batch) | 3,235 | 0 / 0 / 0 | 0.6 s | 448 µs / 328 ms | 0% | 16.2 s (8.73 s) | 334 µs |
| 1,000 files, 40k ag, 5/m | `0071775` (batch) | 3,236 / 3,235 | 0 / 0 / 0 | 0 ms / 0 ms | 384 µs / 328 ms | 1.5–1.8% | 15.1–15.2 s (8.2 s) | 312–314 µs |
| 1,000 files, 40k ag, 5/m | `1402d00` (+by_pid/unlink) | 3,233 | 0 / 0 / 0 | 9.7 s | **320 µs / 164 ms** | 1.0% | **15.5 s (7.52 s)** | **319 µs** |
| 10,000 files, 40k ag, 5/m | `gate2` | 3,228 / 3,235 | 0 / 0 / 0 | 0 ms / 0 ms | n/a | — | 8.5–9.3 s (8.5–9.3 s) | 175–191 µs |
| 10,000 files, 40k ag, 5/m | `0071775` (batch) | 3,230 / 3,230 | 0 / 0 / 0 | 0 ms / 0.6 s | 32–40 µs / 82–98 ms | 0.9% | 8.3–9.6 s (3.0–3.5 s) | 172–198 µs |
| 1 save/file (`MODE=solo`, 10k files, 10k ag, 5/m, prof off) | `gate2` | 835 / 835 | 0 / 0 / 0 | 0 ms / 0 ms | n/a | — | 1.98 / 1.98 s | 158 µs |
| 1 save/file (`MODE=solo`, 10k files, 10k ag, 5/m, prof off) | `0071775` (batch) | 835 / 835 | 0 / 0 / 0 | 0 ms / 0 ms | n/a | 0% | 2.01 / 2.01 s | 160 µs |
| 80,000 ag, 4,000 files, 5/m | `1402d00` (+by_pid/unlink) | 6,601 | **0 / 0 / 0** | 17.5 s | 6.29 s / 8.39 s | 4.3% | 34.3 s (17.5 s) | 346 µs |

Note on `MODE=solo` (1 save per file in batch): open p99 was 0.10 ms on both `gate2` and `scale2`, save p99 was 27–31 ms on `scale2` vs 30–37 ms on `gate2`, and RSS was 30 MB (cgroup 32 MB) on both. `handle_one()` avoids allocating a batch `Vec` when `rx` has a single event.

## Batch coalescing hardening & crash/kill safety

1. **Exact version-id and body matching in `put_disk`**: `pending_puts` stores `(body, base_id, why, version_id)`. Before writing to disk, `put_disk` checks `files[p].back()`: if a newer unpublished version was pushed since, it writes that newer head and stamps that version's id; if a newer version is already `published`, it skips overwriting disk; and after `renameat2` it attaches the new disk stamp strictly to the version matching `v.id == target_id && v.body == write_body` (tested by `sim::coalesced_flush_matches_version_body`).
2. **`PUT-FAILED` retry and conflict fallback**: On non-`ENOENT` `write_staging` or `renameat2` failure, the unpublished head is kept in `retry_puts` and retried on each `sweep()`. After `MAX_PUT_RETRIES` (5) failures, the body is written to `.git/swarmd/conflict-{seq}` and logged as `CONFLICT` so merged edits are never left only in memory (tested by `sim::put_failed_retries_in_sweep_and_falls_back_to_conflict`).
3. **Time cap (`SWARM_BATCH_MS`, default 50 ms)**: `handle_batch()` flushes all `pending_puts` whenever `SWARM_BATCH_MS` elapses (and at the end of every batch), capping in-memory deferral. Saturated 1,000-file btrfs runs (40k agents, 15 s):

   | `SWARM_BATCH_MS` | `put()`s | coalesced | merge CPU | settled after |
   |---:|---:|---:|---:|---:|
   | 20 ms | 43,619 | 2,261 (5%) | 13.53 s | 12.2 s |
   | 50 ms | 40,488 | 6,458 (14%) | 12.71 s | 12.9 s |
   | 200 ms | 29,795 | 11,602 (26%) | 11.91 s | 10.1 s |

4. **Safe startup `sweep_staging()` and audit of running-daemon `unlink_staging()` (`270404b`)**:
   - **Startup preservation**: `Core::sweep_staging()` now runs after `core.adopt(&root)` (before `watch_fd` on `staging_fd`). For each regular `w<digits>` file in `.git/swarmd/`: it is unlinked **only** if empty (`st_size == 0` / 0 bytes read) or byte-for-byte identical to a file currently in `core.files` (checked by `(len, sum)` then exact equality, only for files `<= MAX`). Everything else (unique text, unreadable, non-UTF-8, `> MAX`) is moved with `renameat2(RENAME_NOREPLACE)` into `.git/swarmd/left-<start_unix_secs>/w<digits>` (`0o755`, chowned to repo owner) and logged in a single `LEFTOVER` line (`LEFTOVER .git/swarmd/left-<ts> <N> files (<B> bytes)`). Never deletes when uncertain.
   - **Regression test (`test/leftover.py`)**: Two writers trigger a real `RENAME_EXCHANGE` merge swap while a third open `O_RDWR` fd holds the displaced inode; the daemon is `SIGKILL`ed, a unique line (`ONLY-IN-DISPLACED-EDIT-7741`) is written to the displaced inode so it exists nowhere in the tree, and the daemon is restarted.
     - On `89ea097`: **`FAIL`** (`found=[]`, `log_has_LEFTOVER=False`, exit 1 — `89ea097` silently deleted the unique displaced file).
     - On `270404b`: **`ok`** (`found=['.../.git/swarmd/left-<ts>/w<N>']`, `log_has_LEFTOVER=True`, exit 0).
     - Unit test `daemon::staging_startup_sweep_and_by_pid_pruning` also verifies empty `w1` and duplicate `w2` are deleted while unique `w3` is preserved in `left-<ts>/w3` and logged.
   - **Running-daemon `unlink_staging` audit**:
     - `sweep()`: only unlinks `displaced` entries that expired past the existing 10 s rule.
     - `write_staging` / `homeless` / `put_disk` failure paths: only unlink brand-new `O_CREAT|O_EXCL` staging files that were never exposed via rename.
     - Both `displaced.insert()` replacement sites (`Core::aside` and `Core::put_disk`) now go through `Core::replace_displaced()`: before handing `old_w` to `unlink_staging()`, it verifies `fstatat_nofollow(sfd, old_w).st_ino == ino` (confirming `old_w` is a duplicate hard link to the exact same inode still kept alive by the new `wname` in `displaced`). If `old_w` unexpectedly points to a different inode, it is preserved via `keep_leftovers()` instead of unlinked.
   - `test/kill.sh` (10 kills, 32 agents, btrfs): `0 of 10 kills got stuck` on both `gate2` and `scale2`.

5. **Forensics of the 41/64 random `kill -9` losses under colliding load (`SWARM_TRACE=1`)**:
   - What the 6-pair test counted: 16 in-place (`O_WRONLY | O_TRUNC`) writers hammering 4 files (`f0..f3`, 4 writers per file, 15 ms pause = ~250 saves/s per file), checking each writer's **single last edit finished > 100 ms before `kill -9`** (`16 × 4 = 64` last edits).
   - Forensic breakdown on the 8-CPU btrfs host with `SWARM_TRACE=1` (4 rounds × 16 writers = 64 last edits per row, plus 1-round lag probe):

   | case (16 in-place writers on 4 files) | pause | writers after `kill -9` | avg trace lag at kill | missing >100 ms | in `w*` | in `conflict-*` | in `trace.jsonl` | **nowhere on disk** |
   |---|---:|---|---:|---:|---:|---:|---:|---:|
   | `gate2` (4 rounds) | 15 ms | `SIGSTOP` at kill (`0` post-writes) | 305 ms | **49 / 64** | 10 | 0 | 0 | **39 / 64** |
   | `scale2` `270404b` (4 rounds) | 15 ms | `SIGSTOP` at kill (`0` post-writes) | 338 ms | **56 / 64** | 4 | 0 | 0 | **52 / 64** |
   | `gate2` (4 rounds) | 15 ms | run 200 ms after kill (`1,001` post-writes) | ~300 ms | 18 / 64 | 5 | 0 | 0 | 13 / 64 |
   | `scale2` `270404b` (4 rounds) | 15 ms | run 200 ms after kill (`989` post-writes) | ~300 ms | 27 / 64 | 1 | 18 | 18 | 9 / 64 |
   | `gate2` (1 round) | 200 ms | `SIGSTOP` at kill (`0` post-writes) | 54 ms | **0 / 16** | 0 | 0 | 0 | **0 / 16** |
   | `scale2` `270404b` (4 rounds) | 200 ms | `SIGSTOP` at kill (`0` post-writes) | 75 ms | **0 / 64** | 0 | 0 | 0 | **0 / 64** |
   | `scale2` `270404b` (4 rounds) | 200 ms | run 200 ms after kill (`64` post-writes) | 6 ms | **48 / 64** | 39 | 21 | 48 | **0 / 64** |

   - **Plain conclusion (starting number for later durability work)**: There are two separate mechanisms, and one of them leaves edits **truly nowhere on disk**:
     1. **Daemon queue lag + in-place truncation (nowhere on disk)**: At 15 ms pause (~250 colliding saves/s per file), the merge thread falls **305–338 ms behind `gate`**. When Writer A closes `f0.txt`, `gate` reads Writer A's text into `Ev::Closed { body }` in the in-memory `mpsc` channel `rx` and lets Writer B open `f0.txt` with `O_WRONLY | O_TRUNC`. Writer B truncates `f0.txt`, destroying the only on-disk copy of Writer A's edit while `Ev::Closed` sits only in `swarmd`'s RAM (`in_trace = 0`). When `kill -9` hits, `rx` vanishes: **39 of 64 (`gate2`) and 52 of 64 (`scale2`) >100 ms edits are truly nowhere on disk** (not in the tree, not in `w*`, not in `conflict-*`, not in `trace.jsonl`). (In the `continue_15ms` rows, writers' own later post-kill writes advance `SLOT-w-seq` past `pre100` for some slots, lowering `MISS` from 49–56 to 18–27, while 9–13 remain nowhere on disk.)
     2. **Post-kill overwrites without a daemon (all in `trace.jsonl`, most in `w*`)**: When the daemon is keeping up (`200 ms` pause, `avg_trace_lag = 54–75 ms`), **`0 of 64` >100 ms edits are missing at `kill -9`** (`stop_200ms`). Letting the 4 writers/file continue for 200 ms with no daemon (`continue_200ms`) loses `48 of 64` (3 of 4 writers per file overwritten by the last writer), with **`0` nowhere on disk** (`48/48` in `trace.jsonl`, `39/48` in `w*`).
     3. **Why `docs/DESIGN.md`'s `service.sh` lost only `3 of 1,280`**: `service.sh` keeps queue lag below 100 ms, `systemd` restarts `swarmd` immediately after each kill, and `service.sh` divides by all 1,280 edits of the run rather than only the 16–64 last edits right before kill.

6. **Why `settled_after` was `10.2 s` (100 files) / `9.7 s` (1,000 files) / `17.5 s` (80k agents) on `1402d00` despite `merge_p99 = 29 ms`**:
   - **Nothing in the working tree is moving during those 10 seconds.** Sampling `FILES=100` (4k ag, 60/m, 10 s load, 0.5 s ticks after load stops) shows:
     - Tree files and the merge thread (`swarmd`) go completely quiet as soon as the backlog drains (`tree_changed=False`, `swarmd=0 ms` from `+4.2 s` onward).
     - Meanwhile, `.git/swarmd/w*` holds `12,670` displaced staging files with a **10-second TTL** (`old = Duration::from_secs(10)` in `Core::sweep()`).
     - Every 1.0 s for the next 10 seconds (`+4.7 s` through `+13.3 s`), `sweep()` expires one second's worth of `w<N>` (`12,670 → 9,823 → 8,510 → 6,922 → 5,867 → 4,739 → 3,714 → 2,640 → 1,572 → 479`) and hands them to the `unlink` thread, which burns **20–60 ms of CPU in a single tick**.
     - `src/load.rs` defines quiet as no tree change **and** total daemon CPU (summed across all threads, including `unlink`) delta `<= 21 ms` in every 100 ms sample for `QUIET_MS = 1000 ms`. Each 1.0 s `unlink` burst `> 21 ms` resets `last_change` right before 1,000 ms elapses, keeping `settled_after` running until the 10-second `displaced` TTL finishes expiring (`9.3–10.2 s` after the last swap, or `~7.5 s drain + 10 s TTL = 17.5 s` at 80k agents).
     - (`0071775` did not show this on 1,000 files only because synchronous `unlink` took >200 ms on the merge thread, causing paced `sweep()` to back off to `pace > 1.0 s`, so `QUIET_MS = 1000 ms` elapsed between two sweeps.)

## 5-minute RSS: `by_pid` trimming before (`1402d00`) vs after (`89ea097`)

`89ea097` replaced `Vec<u64>` with inline `VidList::One(u64) | Many(Vec<u64>)`, called `Hist::prune_below(first.id)` where versions leave in both `push()` and `trim()`'s 1-second loop, and included `by_pid` + `stamp_ver` bytes in `trim()`'s `MEMORY_MB` accounting.

- **`TOOLS=1` (hammer 8 agents, 20 files, `PAUSE_MS=60`, `MEMORY_MB=64`, 5 min on btrfs)**:
  - Before (`1402d00`): 30s `33.8 MB` → 60s `76.0 MB` (7,598 vers) → 150s `104.9 MB` (2,444 vers) → 300s `121.8 MB` (1,386 vers).
  - After (`89ea097`): 30s `33.6 MB` → 60s `75.6 MB` (7,603 vers) → 150s `102.9 MB` (2,444 vers) → 300s `123.4 MB` (1,392 vers).
  - Note: `hammer` appends a new line on every save (files grow over the run), and `1402d00` already pruned `by_pid` on its 30 s `trim()` cycle.
- **10,000 agents, 500 constant-size files (`CADENCE=5`, `PROCS=64`, default `MEMORY_MB=1024`, 5 min, ~241k edits, 0 lost / 0 doubled / 0 conflicts on both)**:
  - Before (`1402d00`): 60s `304.8 MB` → 180s `830.7 MB` → 270s `1,240.5 MB` → 300s **`1,261.1 MB`** (`312,839` vers, `sweep_max` 167.8 ms).
  - After (`89ea097`): 60s `305.1 MB` → 180s `832.0 MB` → 270s `1,210.8 MB` → 300s **`1,227.8 MB`** (-33 MB; `313,945` vers, `sweep_max` 122.8 ms, `infer_seen` 3.02 µs, `three` 11.95 µs, `merge_p50` 80 µs, `merge_p99` 6.1 ms).
  - Honest note: uncompressed 2.9 KB version history accounts for ~910 MB of the 1,228 MB at default `MEMORY_MB=1024`; bringing steady RSS down to ~380 MB requires `memory2`'s compressed/delta history.

## Earlier 8-CPU ext4 VM climb (before moving off that host)

On the 8-CPU ext4 VM (20 s runs, `CADENCE=5`, `PROCS=256`, `WORKERS=1`, `THINK_MS=500`, `BEHIND_MS=0`, `SWARM_PROFILE=1`):

| step | build | done /s | lost / doubled / conflicts | settled after | merge p50 / p99 | `three` | `stage` | merge CPU | cgroup |
|---|---|---:|---|---|---|---|---|---:|---:|
| 10,000 ag (500 f) | `4e43f06` base | 811 | 0 / 0 / 0 | 105 ms | 320 µs / 65.5 ms | 170.8 µs | 199.6 µs | 4.46 s | 108 MB |
| 10,000 ag (500 f) | `e1247c3` (opt1+2) | 810 | 0 / 0 / 0 | 0 ms | 256 µs / 41.0 ms | 26.3 µs | 208.5 µs | 3.38 s | 105 MB |
| 40,000 ag (2,000 f) | `4e43f06` base | 3,274 | 0 / 0 / 0 | 10.16 s | 8.39 s / 12.58 s | 161.3 µs | 190.2 µs | 20.64 s | 787 MB |
| 40,000 ag (2,000 f) | `e1247c3` (opt1+2) | 3,273 | 0 / 0 / 0 | 4.56 s | 1.05 s / 5.24 s | 31.7 µs | 269.1 µs | 11.61 s | 562 MB |
| 80,000 ag (4,000 f) | `4e43f06` base | 5,537 | 1,628 / 23 / 23 | `NEVER_QUIET` (29.9 s behind) | 21.0 s / 33.6 s | 115.3 µs | 205.6 µs | 28.53 s | 1,645 MB |
| 80,000 ag (4,000 f) | `e1247c3` (opt1+2) | 6,516 | **0 / 0 / 0** | 19.89 s | 16.8 s / 21.0 s | 30.9 µs | 209.7 µs | 20.87 s | 1,389 MB |
| 160,000 ag (8,000 f) | `e1247c3` (opt1+2) | 8,081 | 1 / 0 / 0 | 26.92 s | 21.0 s / 25.2 s | 22.3 µs | 204.4 µs | 24.37 s | 1,844 MB |

(At 160,000 agents, `open_max=3.35 s`, `save_max=3.36 s`, `think_max=4.86 s` exceeded `RECENT_MS=2 s` with 625 agents per process, producing `reread=27,414`, `three_slow=554`, and 1 lost edit.)

## Verification on `scale2`

- `RUNS=2000 cargo test --release --bin swarmd` on `89ea097` (including `checked()` comparing `by_pid` against both `newest(up)` and `all(up)`, `splice_merge_matches_diffy`, `neutral_lines_never_change_balance`, `coalesced_*`, `put_failed_retries_in_sweep_and_falls_back_to_conflict`, `staging_startup_sweep_and_by_pid_pruning`): **133 passed, 0 failed** (16.35 s).
- `cargo test --release --bin swarmd sim::check::pairs -- --ignored`: **passed** (37.14 s).
- `--features checked` release build: compiles cleanly and ran 178,644 live merges in `scale.sh` with 0 `CHECK` mismatches.
- Handover integration suite on `4e43f06`: `git.sh` 8/8, `editors.sh` 26/26, `table.sh` 0/0/0, `soak.sh` 12/12 styles 0 lost / 0 duplicated, `copied.py` 2/2, `noted.py`, `busy.py` 2/2, `order.py` 20/20, `held.py` + `held.py child` ok; `kill.sh` 0/10 stuck on `0071775`.

---

# scale: number of agents (branch `scale`, rebased onto `gate` 938d57d)

The sections are in the order of the work, newest findings first after this line: what holds now is under "With `fixes` 66023b1 merged" and in "Handover" at the end. "Short answer" and below are the first round, on 3f48d63.

## With `fixes` 66023b1 merged (5e70093)

The merge thread's ceiling did not move in this load: it is still full at about 2,700 to 3,100 saves a second, so the climb still breaks between 40,000 and 80,000 agents at 5 saves a minute.

The 8-CPU machine, one run per step, 20 s, files = agents / 20 (241 lines, 2.9 KB each), hold off, `SWARM_PROFILE=1`. "32 threads" is the old generator (one process); "256 processes" is the new one (`PROCS=256 WORKERS=1`, 4a34497), where the daemon can tell most agents apart.

| agents | generator | done /s | lost | doubled | merged after: median, 99th | caught up after | CPU: merge thread, gate thread | memory |
|---:|---|---:|---:|---:|---|---|---|---:|
| 10,000 | 32 threads | 822 | 0 | 0 | 0.4 ms, 98 ms | at once | 5.3 s, 3.1 s | 113 MB |
| 40,000 | 32 threads | 3,266 | 0 | 0 | 10.5 s, 21 s | 4.9 s | 29.4 s, 9.8 s | 612 MB |
| 80,000 | 32 threads | 6,518 | 2,638 not merged | 5 | 29 s, 50 s | not in 30 s, 48 s behind | 47.5 s, 15.5 s | 1,235 MB |
| 200,000 | 32 threads | 7,283 | 13,637 not merged | 0 | 34 s, 50 s | not in 30 s, 47 s behind | 44.3 s, 16.8 s | 1,413 MB |
| 10,000 | 256 processes | 810 | 0 | 0 | 0.3 ms, 66 ms | 2.5 s | 4.5 s, 3.6 s | 100 MB |
| 40,000 | 256 processes | 3,261 | 0 | 0 | 8.4 s, 12.6 s | 11.7 s | 20.8 s, 11.3 s | 546 MB |
| 80,000 | 256 processes | 6,544 | 16,413 not merged | 1 | 25 s, 34 s | not in 30 s, 32 s behind | 31.2 s, 16.5 s | 1,078 MB |

Where a merged save's time goes on the merge thread now (wall time inside the daemon, 80,000 agents, 256 processes, 113,235 merges):

| part | µs | |
|---|---:|---|
| write the staging file (`stage`) | 189 | one create, write, chown, chmod, stat, mark, close; our own open goes through the gate thread like anybody's |
| three-way merge (`three`) | 124 | with the bracket check, on a 241-line Rust file; 160 to 176 at 10,000 and 40,000 agents |
| swap it in | 32 | |
| choose the base (`infer`) | 21 | 97 to 138 with the one-process generator: that part was the generator's doing |
| stat, rest of put, log | 13 | |
| **CPU per merged save, merge thread** | **276** | 342 to 383 with the one-process generator |

- **The merge thread is still the limit, not the gate thread.** The gate thread costs 126 to 220 µs of CPU per save here (4,500 to 8,000 saves a second).
- **What would lift it** is the staging write and the merge, 313 of 380 µs. Both can leave the merge thread (that was the worker cut), or get cheaper where they are: the staging write waits for the gate thread to answer our own open.
- **`left()` costs nothing that can be measured at 100,000 agents.** Hold off, 20 s: with 256 processes the gate thread looked 551 times, at 584 threads in all, 10.7 µs a look, which is 6 ms of its 18 s. With one process: 573 looks, 615 threads, 18 µs a look, 10 ms of 14 s.

### The hold at the gate, done again (8dbde2b)

While the merge thread is more than `BEHIND_MS` behind, a program that opens a file to read waits at the gate before any rule has looked at it. Nobody is noted anywhere while waiting. When the merge thread has caught up they are looked at afresh, oldest first, 256 a round, and are let in or made to wait for a file by the same rules as anybody. Still off unless `BEHIND_MS` is set.

The 8-CPU machine, `BEHIND_MS=200`, 256 processes, 20 s, 5 saves a minute asked:

| agents | asked /s | done /s | lost | doubled | merged after: median, 99th | memory |
|---:|---:|---|---|---|---|---|
| 80,000 | 6,667 | 1,733, 2,458, 2,474 | 0, 0, 0 | 0, 0, 0 | 0.5 to 0.7 s, 2.6 to 5.2 s | 264 to 354 MB |
| 200,000 | 16,667 | 3,601, 2,701, 3,117 | 0, 0, 0 | 0, 0, 0 | 0.4 to 0.5 s, 1.6 to 6.3 s | 381 to 501 MB |
| 500,000 | 41,667 | 3,341, 3,610 | 0, 0 | 0, 0 | 0.3 to 0.4 s, 1.6 to 2.6 s | 581 to 597 MB |

Without it (table above) 80,000 agents are 32 s behind after 20 s at 1,078 MB and rising.

- A reader waited 0.3 to 0.6 s on average, 5,000 to 11,000 of them per run; the longest save took 2 to 5 s.
- **Only readers wait.** A first version made writers wait as well and lost 1 save of 50,000 in two of three runs at 80,000 agents. A program that opens to write counts as the file's writer from the moment it asks, and several rules (in the gate and in `Ev::Moved`) read "has a writer" as "somebody we let in is in the middle of writing, and its close will bring the text". I did not trace which of them lost the save.
- So a program that only writes is never slowed. Agents read before they save, which is what slows them here.
- With the one-process generator, 80,000 agents, three runs: lost 0, 0, 0, doubled 0, 2,494 to 2,685 saves a second, merged after 0.4 to 0.5 s (median), 397 to 421 MB.
- No unit test: the gate thread has none. What bites is the scale test with `BEHIND_MS` set. On the 12-thread machine, with the hold forced whenever the merge thread is 1 ms behind (`BEHIND_MS=1`): `table.sh` 0 lost and `test/copied.py` ok.
- Not done: `endure` and `soak.sh` with the hold forced (two `endure` pairs were still waiting for the lock: see Handover).

## Rebased onto 938d57d

Every measurement in the sections below was made before the rebase, on 3f48d63, and names the old commits. Backups: `scale-before-rebase` (on 3f48d63), `scale-on-497ac26`.

**`scale` no longer holds the worker commits.** After the bisect below they moved to the branch `scale-workers` (tip 4f50aaf). `scale` is six commits on 938d57d, tip 1bd27d3, and after that the merge of `fixes`.

| before | now | |
|---|---|---|
| d545a08 | 337a24e | load generator |
| 025b0c3 | a9be77a | honest settle, CPU per thread |
| c31f3f8 | 3e71347 | profile, gate hold |
| dc08f10 | d7bb7fa | buffered log, paced sweep, `idle.sh` |
| d85c8e0 | e128be3 | workers (on `scale-workers` only) |
| 06b9d51 | c940030 | waiting events ahead of the wall (on `scale-workers` only) |
| 9198c05 | d4ad7fd | waiting events keep their time (on `scale-workers` only) |
| 826a6a6 | 74837d2 | hold off by default |
| | 7b31e84 | new: a close of a name in `went` waits for the file it went to (on `scale-workers` only; no test tells it apart) |
| | 1bd27d3 | new: `idle.sh` stops its daemon in a trap |

Conflicts, both times: two additions at one place in `src/daemon.rs`. In the close handler the new `went` branch is kept and only the plain save after it may go to a worker. In `gate()` the hold is still one parameter and one block at the top of `answer`.

Checks of `scale` without the worker commits (1bd27d3):

- The 12-thread machine: `RUNS=2000 cargo test --release` 102 passed, 0 failed, 1 ignored. `table.sh` 0 lost, 0 doubled, 0 conflicts. `git.sh` 8/8. `editors.sh` 26/26. `test/copied.py` both cases ok. `soak.sh` 12 styles, 0 lost, 0 duplicated.
- the 8-CPU machine, `endure <dir> 1000 4000 1 2`, one minute, three rounds in turn with unchanged `gate` 938d57d:

  | | `gate` 938d57d | `scale` 1bd27d3 |
  |---|---|---|
  | lost, doubled, last edits wrong of 4,000 | 0, 0, 0 in all three | 0, 0, 0 in all three |
  | edits | 29,817, 29,621, 29,836 | 29,561, 29,791, 29,794 |
  | daemon CPU, s | 11.6, 27.0, 11.8 | 17.2, 10.4, 11.8 |
  | memory, MB | 193 | 192 to 193 |

  No difference that the spread between equal runs does not cover.

Checks with the worker commits still in (tip 4f50aaf, both switches off):

- The 12-thread machine (load 180 to 820): `RUNS=2000 cargo test --release` 105 passed, 0 failed, 1 ignored. `table.sh` 0 lost, 0 doubled, 0 conflicts. `git.sh` 8/8. `editors.sh` 26/26. `soak.sh` 12 styles, 0 lost, 0 duplicated.
- the 8-CPU machine, under the lock, one run each: `endure <dir> 1000 4000 1 2` with defaults 29,804 edits, 0 lost, 0 doubled, 0 of 4,000 wrong; with workers forced on every merge 29,789 edits, 0, 0, 0 of 4,000.
- `test/disk.sh` (2,000 agents, 500 files, 1 minute, 3 s stalls), unchanged `gate` 938d57d and this branch in turn:

  | machine | build | lost | doubled | files with conflicts | last edits wrong, of 8,000 |
  |---|---|---:|---:|---:|---:|
  | The 8-CPU machine | `gate` | 0 | 0 | 0 | 0 |
  | The 8-CPU machine | this branch | 0 | 0 | 0 | 0 |
  | The 8-CPU machine | `gate` | 0 | 0 | 0 | 0 |
  | The 8-CPU machine | this branch | 0 | 0 | 0 | 0 |
  | The 12-thread machine, load 179 | `gate` | 7 | 17 | 3 | 16 |
  | The 12-thread machine, load 186 | this branch | 0 | 0 | 1 | 20 |
  | The 12-thread machine, load 304 | `gate` | 1 | 0 | 1 | 16 |
  | The 12-thread machine, load 250 | this branch | 4 | 0 | 2 | 18 |

  It passes on the 8-CPU machine for both, in both pairs, and fails on the loaded the 12-thread machine for both.
- Few agents, before and after: The 8-CPU machine, 10,000 agents at 5 saves a minute, 15 s, six rounds in turn on the same base. The branch had `SWARM_PROFILE=1` in rounds 1 to 3 and nothing set in rounds 4 to 6.

  | | `gate` 938d57d | this branch |
  |---|---|---|
  | lost, doubled | 0, 0 in all six | 0, 0 in all six |
  | saves a second | 803, 800, 799, 795, 804, 802 | 806, 794, 806, 793, 800, 800 |
  | daemon CPU, s | 8.7, 10.1, 9.3, 11.1, 10.1, 8.4 | 8.1, 10.5, 9.5, 11.2, 8.1, 7.9 |
  | memory, MB | 88 to 89 | 88 to 89 |
  | save, median, ms | 0.24, 0.28, 0.25, 0.31, 0.26, 0.23 | 0.26, 0.28, 0.25, 0.32, 0.27, 0.24 |
  | open, 99th, ms | 0.30, 0.32, 0.37, 0.94, 0.43, 0.33 | 0.75, 0.47, 0.45, 0.47, 0.81, 0.63 |
  | save, 99th, ms | 0.62, 0.84, 0.73, 3.40, 0.90, 0.57 | 1.20, 1.00, 0.92, 1.40, 1.30, 1.20 |

  Nothing lost. Throughput, CPU, memory and the median are the same. **The 99th percentile of open and of save is higher on the branch in five of six rounds**, by 0.1 to 0.6 ms, with the profile on or off. So with few agents the branch is slightly slower in the tail, and I have not found why: on the merge thread the default path does the same steps in the same order (checked against `gate`: the clock is set the same way, sweeps were as frequent). A bisect followed.
- Bisect of that tail, the 8-CPU machine, four daemons in turn, three rounds, profile off, 0 lost and 0 doubled in all twelve:

  | daemon | save, 99th, ms | open, 99th, ms | save, median, ms |
  |---|---|---|---|
  | `gate` 938d57d | 0.93, 0.97, 1.20 | 0.42, 0.48, 0.50 | 0.28, 0.21, 0.26 |
  | a9be77a: the same daemon code as `gate`, a control | 0.71, 1.20, 1.30 | 0.36, 0.52, 0.58 | 0.22, 0.22, 0.28 |
  | d7bb7fa: profile, hold (off), buffered log, paced sweep | 0.94, 1.20, 1.50 | 0.44, 0.47, 0.71 | 0.26, 0.24, 0.31 |
  | tip: the worker commits as well | 0.79, 3.60, 2.70 | 0.41, 0.63, 0.79 | 0.24, 0.25, 0.26 |

  The control differs from `gate` by as much as d7bb7fa does, so up to d7bb7fa nothing is measurable. Over all nine rounds the tip's 99th percentile of save is above `gate`'s in seven (median 1.2 against 0.9 ms). So the slower tail, as far as it is real, came with the worker commits (e128be3 to 7b31e84), which also split `three` and `put` on the default path. **Take the branch without them.**
- A mismatched comparison, kept because it lost edits: three earlier rounds had the branch still on 497ac26 against `gate` 938d57d. `gate` lost 0, 0, 0; the branch lost 0, 0, 15. The losing round had 138 child programs started from threads, the case 938d57d fixes, and the three rounds on the same base lost nothing. So the base is the likely cause, not shown.

## Short answer

- **The merge thread is full at about 2,500 saves a second on the 8-CPU machine**, which is 30,000 agents at 5 saves a minute. Above that it falls behind without limit: 8 s (median) late at 40,000 agents, 21 s at 80,000, and at 200,000 it had not caught up 30 s after the load stopped.
- **The other cut can work for the merge thread, but not as far as 500,000.** Of 425 µs per save, 51 µs is bookkeeping that must stay on the owner. That is a ceiling of 19,600 saves a second (235,000 agents), not 42,000. And the gate thread, at 146 µs per save, is full at 6,800 saves a second (82,000 agents) before that.
- **Workers are implemented, off by default, and not ready.** They gave no more throughput (2,482 against 2,482 saves a second) because the largest part, choosing the base by content, still runs on the owner. On the 8-CPU machine with workers one run of three doubled 69 edits.
- **Backpressure at the gate is implemented, off by default, and not safe.** It does hold the delay and the memory down (500,000 agents asked: 0.5 s median delay, 619 MB, 0 lost) but lost 1 and 8 of 50,000 saves in two of three runs on the 8-CPU machine.
- **What to take:** the commits up to d7bb7fa, then 707c1a7 (hold off by default) and 4f50aaf (`idle.sh` trap), without the four worker commits. With few agents that is not measurably different from `gate`; the tip is slightly slower in the tail (see the top).

## Where a save's time goes

The 8-CPU machine, 10,000 agents, 5 saves a minute, 20 s, 15,854 saves, daemon not behind. `SWARM_PROFILE=1`, per save, merge thread only:

| part | µs | share | can leave the owner |
|---|---:|---:|---|
| choose the base by content (`infer` without lookups) | 201 | 47% | yes, pure |
| three-way merge | 71 | 17% | yes, pure |
| write the staging file | 71 | 17% | yes |
| swap it in | 13 | 3% | yes, per file in order |
| stat, rest of put, log | 10 | 2% | partly |
| sweep, once a second | 8 | 2% | no, but can be made incremental |
| bookkeeping (who read what 15, event handling 36) | 51 | 12% | no |
| **total** | **425** | | |

Other threads per save: gate 146 µs, names 21 µs. Whole daemon: 576 µs of CPU per save.

The 201 µs for choosing the base is inflated by the load generator: all its agents are one process, so every save has several candidate versions to compare. An agent in its own process has one candidate and skips this.

## The climb

The 8-CPU machine (8 vCPU, ext4), `test/scale.sh`, 5 saves a minute, 20 s per step, one run per cell. Files = agents / 20, so 20% to 57% of saves start from a stale copy.

| agents | asked /s | build | done /s | lost | doubled | merged after: median, 99th | caught up after | daemon CPU (merge thread) | memory |
|---:|---:|---|---:|---:|---:|---|---|---|---:|
| 10,000 | 833 | as today | 793 | 0 | 0 | 0.4 ms, 25 ms | 0.1 s | 9.1 s (6.5) | 113 MB |
| 40,000 | 3,333 | as today | 3,127 | 0 | 0 | 8.4 s, 21 s | 3.1 s | 44 s (33) | 583 MB |
| 80,000 | 6,667 | as today | 5,574 | 0 | 0 | 21 s, 42 s | 24 s | 68 s (51) | 1,046 MB |
| 100,000 | 8,333 | as today | 4,938 | 0 | 0 | 21 s, 42 s | 25 s | 63 s (47) | 963 MB |
| 200,000 | 16,667 | as today | 6,857 | 22,103 not merged | 0 | 29 s, 50 s | not in 30 s | 74 s (53) | 1,307 MB |
| 80,000 | 6,667 | gate holds | 2,482 | **1** | 0 | 0.8 s, 2.6 s | at once | 27 s (19) | 404 MB |
| 200,000 | 16,667 | gate holds | 2,812 | **8** | 0 | 0.7 s, 1.8 s | at once | 25 s (17) | 461 MB |
| 500,000 | 41,667 | gate holds | 2,755 | 0 | 0 | 0.5 s, 1.8 s | at once | 25 s (18) | 619 MB |
| 80,000 | 6,667 | holds + 4 workers | 2,482 | **5** | **69** | 0.3 s, 1.3 s | at once | 30 s (18) | 395 MB |
| 200,000 | 16,667 | holds + 4 workers | 2,754 | 0 | 0 | 0.2 s, 1.0 s | at once | 26 s (15) | 435 MB |
| 500,000 | 41,667 | holds + 4 workers | 2,844 | 0 | 0 | 0.3 s, 1.6 s | at once | 27 s (17) | 643 MB |

- "As today" is this branch with `BEHIND_MS=0` and no workers. The first five rows used 8 generator threads, the rest 32, so `done` is not comparable across that line.
- 500,000 agents were not run on the build as today, and no faster pace was run: the bench lock was taken most of the time.
- Every row is one run. The comparison with `gate` in alternating rounds was done after the rebase, for 10,000 agents only: see the top.
- "As today" loses nothing in 20 s while far behind. It cannot stay that way: memory grew about 50 MB a second at 80,000 agents.

## What I changed

| commit | what | state |
|---|---|---|
| d545a08 | load generator and `test/scale.sh`, taken from neon-scale 0ee36ee | merge |
| 025b0c3 | generator waits until no file changes and the daemon is idle before judging; CPU per thread | merge |
| c31f3f8 | `SWARM_PROFILE` (the split above); gate holds opens while the merge thread is behind (`BEHIND_MS`); generator rereads when its own save is more than 1.5 s after its read | profile: merge. Hold: see 826a6a6 |
| dc08f10 | log written in blocks when busy (1.2 µs per line); sweep no more often than 50 times its own length; `test/idle.sh` | merge |
| d85c8e0, 06b9d51, 9198c05 | workers (`SWARM_WORKERS`, default 0): `three` and `put` split into stateless halves, per-file queue, tied names, wall for folder events, three tests | not ready |
| 826a6a6 | `BEHIND_MS` default 0, fault written down | merge with c31f3f8 |

The four worker and hold commits also touch the default path (the split of `three` and `put`, `take`). Checks on the 12-thread machine: `RUNS=2000 cargo test --release` 96 passed, 0 failed, 1 ignored at 826a6a6, including the new explorer that chooses which worker finishes first and the two random simulations with workers. `table.sh` (0 lost, 0 doubled), `git.sh` 8/8, `editors.sh` 26/26, `soak.sh` (0 lost, 12 styles) at 9198c05, when the hold was still on by default. Again at 826a6a6, at load 350 to 2,000: `table.sh` 0 lost, 0 doubled; `soak.sh` 12 styles, 0 lost, 0 duplicated; `git.sh` 8/8 in 4 of 5 runs, and once 3 wrong (a folder inside a project, merges after `git clean -fdx`, merges in a worktree), where unchanged `gate` was 8/8 in 2 of 3 runs and once 2 wrong (the last two of the same three) in the same minutes. `editors.sh` 26/26 in a full run; in an earlier run cut off at 110 s the case `held-read` failed once at load 1,600 and then passed 3 of 3, as did unchanged `gate`. `endure`: see below.

## Is the load generator honest

Mostly, with three limits that I fixed or marked.

- It judged at once if the first look found nothing wrong. Fixed: it waits until nothing changes.
- All agents are threads of one process. The daemon tells one process's reads apart by content for 2 s only, so a save that came later than that after its read looked like a loss that was the generator's. Fixed by rereading, and `reread=` counts how often. In the held runs that is half of all saves, so those runs test the hold more than the merge.
- One blocked open stalls every agent on that thread. `done` is therefore lower than a real swarm would get. More generator threads help (`WORKERS=32`).
- It cannot show the wake-up cost of thousands of processes waiting at the gate, because at most 32 threads ever wait.

## Idle cost

`test/idle.sh`, real processes that each read 4 files and then sleep. One run per machine.

| | The 8-CPU machine, 20,000 files, 10,000 agents | The 12-thread machine, 2,000 files, 2,000 agents |
|---|---:|---:|
| idle project, memory | 28 MB | 6.5 MB |
| idle project, CPU | 1 ms a second | under 2 ms a second |
| each idle agent, memory | 806 bytes | about 1 KB |
| each idle agent, CPU | 0.3 µs a second (3 ms a second for all, which is the clock's resolution) | none seen |
| an agent starting (4 opens), daemon CPU | 116 µs | 340 µs |

So an idle project costs about 1.4 KB per file and nothing else, and 500,000 idle agents would cost about 400 MB.

## What failed

- **Workers give no speed-up yet.** They take the merge and the staging write (142 of 425 µs) but the owner then spends 400 to 500 µs per finished job on the swap and on the events that waited.
- **Workers double edits.** the 8-CPU machine, 80,000 agents: 5 lost, 69 doubled, 1 conflict. That run also had the hold on, which alone lost 1 and 8, but doubled edits and a conflict appeared only with workers. Cause not found. Forced on for every merge, `endure` passed on the 8-CPU machine (0 of 4,000) and ended with 3,519 of 4,000 wrong on the 12-thread machine, where the load makes it worthless (below); `soak.sh`, `table.sh`, `git.sh`, `editors.sh` and a 40,000-agent scale run passed there with workers forced. One cause was found and fixed on the way (9198c05: an event that waited was dated late; 4 of 2,000 random runs).
- **The hold lets two in-place writers of one file in together** after a wait. My repair made every writer wait 2 s (a program asking to write already counts as the file's writer) and is taken out.
- **`endure` on the 12-thread machine decided nothing today.** The machine was at load 190 to 1,600 from other runs. One minute of `swarmd endure <dir> 1000 4000 1 2`, in the order run:

  | build | load at start | lost | doubled during the run | last edits wrong at the end, of 4,000 |
  |---|---:|---:|---:|---:|
  | this branch, defaults | 410 | 0 | 8,271 | 167 |
  | this branch, defaults | 384 | 0 | 8,386 | 3 |
  | this branch, `BEHIND_MS=200` | 140 to 380 | 0 | 3,887 | 935 |
  | `gate` 3f48d63, unchanged | 261 | 0 | 5,874 | 0 |
  | this branch, `BEHIND_MS=200` | 421 | 0 | 1,853 | 2,040 |
  | `gate` 3f48d63, unchanged | 187 | 0 | 0 | 0 |
  | this branch, `BEHIND_MS=200` | 64 | 26 | 5,649 | 2,484 |
  | `gate` 3f48d63, unchanged | 420 | 0 | 6,915 | 3,791 |
  | this branch, defaults | 1,615 | 11 | 642 | 570 |

  The unchanged build ends with 0 wrong at load 187 and 261 and with 3,791 wrong at load 420, so these rows measure the machine. The hold was the worst in every pair it was in, which is a reason to distrust it and not a proof. Earlier, at load 150 to 200, this branch passed the same test three times with 0 of 4,000 wrong (dc08f10, d85c8e0, 9198c05; the hold was then on by default at 200 ms; the third showed 24 doubled during the run).
- **`endure` on the 8-CPU machine, under the bench lock, one run each, final build 826a6a6:** defaults 29,790 edits, 0 lost, 0 doubled, 0 of 4,000 wrong at the end. Workers forced on every merge (`SWARM_WORKERS=4 DEFER_MS=0`) 29,781 edits, 0, 0, 0 of 4,000. With `BEHIND_MS=200` 29,780 edits, 0, 0, 0 of 4,000; at this load the daemon is never 200 ms behind there, so this says the switch does no harm when idle, not that holding is safe.
- The new explorer (`workers_finish_in_any_order`) passes even with the per-file queue disabled; only the two random simulations fail without it.

## Next

1. Hold before the gate decides who goes in: queue the permission event itself and run it through the normal admit-or-park code on release. That is in `gate()`.
2. Make the owner's share small before adding threads: an index from process to versions read (15 µs), and an incremental sweep (one sweep took 0.24 s at 96,000 versions on the 8-CPU machine, up to 1.4 s on the 12-thread machine).
3. Move the choice of base to the worker with the merge, or skip it when one candidate remains.
4. Find the doubling with workers using `endure` on a quiet machine, before anything else on that path.
5. The gate thread is the next ceiling at about 82,000 agents.

## Handover

Tip of `scale`: see `git log scale -1`. It is six commits on 938d57d, then 5e70093 (merge of `fixes` 66023b1), 4a34497 (load generator with many processes), 8dbde2b (the hold), and this report. The worker commits are on `scale-workers` (tip 4f50aaf), not in `scale`. Backups: `scale-before-rebase`, `scale-on-497ac26`.

### Commands

Build, then from the repo root, with a scratch folder `<dir>` on the disk to test. `scale.sh` seeds, starts the daemon, stops it in a trap, and exits 2 if an edit is lost or doubled. Run timed rounds under the bench lock with `flock -o`.

The paced climb, agents played by 256 processes of one thread each, 5 saves a minute, 20 s a step, profile on:

```
SECS=20 CADENCE=5 THINK_MS=500 WORKERS=1 PROCS=256 SWARM_PROFILE=1 SETTLE_MAX_S=30 PRINT_LOST=1 \
  test/scale.sh <dir> 10000 40000 80000 200000
```

- `scale.sh` stops at the first step that fails. To run every step whatever happens, call it once per step.
- The same with the hold: add `BEHIND_MS=200`.
- The old generator, all agents in one process: leave out `PROCS`, set `WORKERS=32`.
- Another daemon build under the same generator: `DAEMON_BIN=<path to swarmd>`.
- Files are agents / 20 unless `FILES=<n>`; each is 241 lines, 2.9 KB.

What the output line says: `LOST`, `doubled` (judged after nothing changes any more; `NEVER_QUIET` if that did not happen within `SETTLE_MAX_S`, and then `LOST` counts saves not merged yet), `merge_p50`/`merge_p99` (how long after a save it was merged, µs), `behind_now`, `reread` (agents that read again because their save came more than 1.5 s after their read), `cpu_gate`/`cpu_names`/`cpu_merge` (CPU by daemon thread), `daemon_rss`.

The profile (`SWARM_PROFILE=1`, also written once a second to `.git/swarmd/metrics` in the project): `name=NxUus` is N times, U µs each, wall time on the merge thread. `infer` choosing the base, `three` the merge, `stage` writing the staging file, `swap`, `put_rest`, `stat`, `log`, `sweep`; `opened`/`closed`/`moved`/`other` are whole events. From the gate thread: `looks=NxUus looked_at=T` (calls of `left()`, threads looked at), `held=NxMms` (readers that waited for the merge thread, and for how long on average).

Idle cost: `test/idle.sh <dir> [files] [agents] [seconds]`.

### Results so far

- **Ceiling, hold off, `fixes` 66023b1 merged:** the merge thread is full at 2,700 to 3,100 saves a second. 40,000 agents: 0 lost, merged after 8 to 10 s (median). 80,000: 32 to 48 s behind after 20 s and rising, memory over 1 GB. Table at the top of this report.
- **Hold (`BEHIND_MS=200`):** 0 lost, 0 doubled in three runs each at 80,000 and 200,000 agents and two at 500,000 with 256 processes, and in three at 80,000 with the one-process generator (2,494 to 2,685 saves a second, merged after 0.4 to 0.5 s, 397 to 421 MB). Off by default: `Load::new` in `src/daemon.rs`.
- **Few agents:** against `gate` 938d57d nothing measurable, for `scale` without workers (six scale rounds, three `endure` rounds, a control build). Not repeated after the merge of `fixes`.
- **Checks on the tip 8dbde2b, the 12-thread machine:** `RUNS=2000 cargo test --release` 117 passed, 0 failed, 2 ignored; `table.sh` 0 lost, also with the hold forced (`BEHIND_MS=1`); `test/copied.py` ok both ways; `git.sh` 8/8; `editors.sh` 26/26; `endure` hold off 0 lost, 0 doubled, 0 of 4,000. Not run on the tip: `soak.sh`, `busy.py`, `held.py`, `noted.py`, `disk.sh`.

### Where the time goes

Per merged save on the merge thread, 80,000 agents, 256 processes, `fixes` merged: 276 µs of CPU. By wall time: staging write 189 µs, merge with the bracket check 124 µs (160 to 176 at 10,000 and 40,000 agents), swap 32, base 21, the rest 13. The staging write and the merge are 313 of 380 µs. The gate thread costs 126 to 220 µs of CPU per save, so it is second, at 4,500 to 8,000 saves a second.

The base cost 97 to 138 µs with the one-process generator and 21 to 35 µs with 256 processes: use `PROCS` for anything about `infer`.

### `left()`

At 100,000 agents, hold off, 20 s: 551 looks at 584 threads, 10.7 µs a look, 6 ms of the gate thread's 18 s (256 processes); 573 looks, 10 ms of 14 s (one process). Not a cost. The counter is in the profile line (`looks=`, `looked_at=`).

### Left to do, in order

1. Merge `main` c2da8a0 into `scale` (it contains 66023b1). Expect conflicts only where this branch adds to `src/daemon.rs`: `Core::new` (the buffered log), the timed lookup in `infer`, the `Load` block before `gate()`.
2. Quick checks on the merged tip: `RUNS=2000 cargo test --release`, `git.sh`, `editors.sh`, `table.sh`, `soak.sh`, `copied.py`, `busy.py`, `held.py`, `noted.py`. Give the lead the merged hash.
3. Profile at 40,000 and 80,000 agents with the climb command above, and say where the time goes now.
4. Climb 40,000, 80,000, 200,000, hold off, 0 lost being the bar. If edits are lost, look first for closes told twice when a jammed group is replaced (a fix is coming from perf-opus) before suspecting this branch.
5. The hold: `endure` and `soak.sh` with it forced (`BEHIND_MS=1`, through a wrapper script that sets it and execs the daemon), then decide whether it is on by default. Find which rule loses a save when writers wait as well, if writers should ever wait.
6. Workers (`scale-workers`) only if the merge thread is the ceiling again after 1 to 4. They double edits (5 lost, 69 doubled in one of three runs at 80,000) and the cause is not found.

### Output of rounds still running

- The 12-thread machine, `~/swarmd-scale/gates7.log`: two pairs of one-minute `endure`, hold off against hold forced at 1 ms, each waiting for `~/heavy.lock`. The first "off" round is in: 0 lost.

Finished, for reference, on the 8-CPU machine in `/workspace/swarmd-scale/`: `climb.log` (every climb and hold run, raw lines, tags `fixes`, `procs`, `hold3` = writers held too, `hold4` = readers only, `hold5` = one process, `left`), `ab.log` and `ab4.log` (10,000 agents against `gate`, and the bisect), `endure.log`, `disk.log`. The scripts that made them are beside them (`climb.sh <tag> "<env>" agents...`).
