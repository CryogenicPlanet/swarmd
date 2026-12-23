# `gate-fast` Performance Report

Branch: `gate-fast` (rebased onto `main` `adf6d99`, which merges `hardening` `7f0e2a5`).
Target: Gate thread cost per save on an ordinary swarm (`200 files, claude style, POOL_THREADS=8, 64 agents x 40 = 2,560 edits, PAUSE_MS=20, GAP_MS=0`, 8-core Linux host, alternating pairs under `flock -o ~/heavy.lock`).

---

## 1. Baseline Profile (`7e0477c` / `main adf6d99`)

On `7e0477c` (same gate code as `adf6d99`), the uninstrumented `claude` workload ran at **2,702 edits/s**, `behind = 9 ms`, Core **52.4 µs/save** (14.2% busy), Gate **296.3 µs/save** (79.9% busy), names **13.0 µs/save**.

Instrumented `gate()` active time (`745.21 ms` across `8,640` poll cycles, `10,689` `FAN_OPEN_PERM`, `2,605` `FAN_CLOSE_WRITE`, `8,083` `FAN_CLOSE_NOWRITE`, `parked = 0`, `doubt_max = 2,543`):

| Component | Calls | Total (ms) | µs/save | Share of Gate | Notes |
|---|---:|---:|---:|---:|---|
| **`doubt.retain`** | 8,640 | 205.39 | 80.2 | 27.6% | Scans up to 2,543 entries every poll even when `parked.is_empty()` |
| **`left_with` (`/proc/<pid>/fdinfo`)** | 2,304 | 123.01 | 48.1 | 16.5% | Cross-thread closes on tmpfs (`GAP=0`); see §5 for btrfs (`321 µs/save`!) |
| **`admit_call` + `ans_call` + `again_call`** | 10,815 | 116.47 | 45.5 | 15.6% | `/proc/<tid>/syscall`: `10,393` admit + `4` ans + `418` again |
| **`ev_stat` + `admit_stat` + `ans_stat`** | 42,513 | 40.02 | 15.6 | 5.4% | `21,377` ev (`20.27 ms`) + `10,447` admit (`9.57 ms`) + `10,689` ans (`10.18 ms`) |
| **`ans_name`** | 7,881 | 33.70 | 13.2 | 4.5% | `mounts.name()` in `answer()` |
| **`read` (fanotify)** | 17,736 | 33.14 | 12.9 | 4.4% | Kernel event reads |
| **`cl_slurp` + `cl_name`** | 2,605 | 25.44 | 9.9 | 3.4% | `13.85 ms` slurp + `11.59 ms` name lookup |
| **`ans_allow` + `drop_fd`** | 10,689 | 24.02 | 9.4 | 3.2% | `FAN_ALLOW` write + closing event fds |
| **`hw_perm`** | 9,277 | 20.62 | 8.1 | 2.8% | `has_writer(&f)` (`F_SETLEASE`) on opens |
| **`empty_held`** | 2,563 | 16.04 | 6.3 | 2.2% | Pinning empty new files in `held` |
| **`ans_learn` + `shard_mark`** | — | 15.56 | 6.1 | 2.1% | `8.03 ms` learn + `7.53 ms` shard |
| **Hardening additions (explicitly measured)** | | | | | |
| — `inode_gen` (`FS_IOC_GETVERSION`) | 13,010 | 9.98 | 3.9 | 1.3% | `0.77 µs/call` |
| — `PeerWrites::has` (direct map lookup) | 15,768 | 3.36 | 1.3 | 0.5% | Plus indirect `~4,205` `call(tid)` reads (`~44 ms`) on sharded opens |
| — `OwedWrites::note_sent` (`sent`) | 2,563 | 0.88 | 0.3 | 0.1% | `0.34 µs/call` |
| — `last_ev` | 10,447 | 0.83 | 0.3 | 0.1% | `0.08 µs/call` |

Hardening's direct data structures (`inode_gen`, `sent`, `last_ev`, `PeerWrites::has`) cost only **5.8 µs/save** combined (2.0% of Gate). The dominant costs were `doubt.retain` (27.6%), `left_with` (16.5% on tmpfs, 66% on btrfs), and `/proc/<tid>/syscall` (15.6%).

---

## 2. Step 1 — G1: Skip per-poll `doubt.retain` when nobody is parked (`bacbb1d`)

**Rule & proof:**
- `doubt` is read **only** in the `if !doubt.is_empty() && !parked.is_empty()` block and in the patience check (`!parked.is_empty()`). Nothing reads `doubt` while `parked.is_empty()`.
- `doubt.remove(&ino)` already runs in O(1) alongside `inside.remove(&ino)` (closes, inode-gen eviction, `rescue_owed`, `doubt` wakeup), and the 5 s sweep runs `doubt.retain(|ino| inside.contains_key(ino))` so `doubt` stays bounded even if nobody ever parks.
- **Change:** gate the per-poll `doubt.retain` on `!parked.is_empty() && !doubt.is_empty()` and add `doubt.remove(&ino)` at every `inside.remove(&ino)` site.

**6 alternating quiet pairs (`7e0477c` vs `bd63e28`, rebased as `bacbb1d`; `runnable=1/858`):**

| Round | Old Gate (µs/save) | New Gate (µs/save) | Old Busy | New Busy | Old Rate | New Rate |
|---|---:|---:|---:|---:|---:|---:|
| R1 | 296.46 | 222.87 | 80.1% | 61.3% | 2,701 | 2,750 |
| R2 | 294.26 | 222.86 | 79.2% | 61.2% | 2,693 | 2,744 |
| R3 | 298.89 | 222.83 | 80.7% | 61.2% | 2,699 | 2,748 |
| R4 | 297.10 | 222.39 | 80.1% | 61.1% | 2,696 | 2,747 |
| R5 | 295.44 | 223.43 | 79.6% | 61.4% | 2,694 | 2,748 |
| R6 | 295.45 | 222.41 | 79.5% | 61.1% | 2,691 | 2,746 |
| **Mean** | **296.27** | **222.80 (-24.8%, -73.5 µs, 6/6)** | **79.9%** | **61.2% (-18.7 pp)** | **2,696** | **2,747 (+1.9%)** |

Verified: `test/answered.py` 13/13 pass; `test/pool.sh` (4 suites × 3 rounds = 122,880 edits): 0 lost/dup/markers/emptied/rescued/no_holder/conflicts/panics.

---

## 3. Step 2 — Safe `admit()` stat reuse + `answer()` fresh stat + `has_writer` dedup (`bfa5c70`)

### Rejected attempt (`ec7e23e`, dropped) and `test/stat_race.py`
An initial version (`ec7e23e`) reused `ev_stat`'s `(stamp, ctime)` in both `admit()` and `answer()` when `has_writer(&f) == false` or `!other_any && m.len() == 0`. That had a real race:
- **T0:** `ev_stat` reads `S0` while writer W still holds `f.txt` open.
- **T1:** W writes `W-edit` in place (`S1`) and closes (its `FAN_CLOSE_WRITE` is in the next batch).
- **T2:** `has_writer(&f)` returns `false` (proving `i_writecount == 0` at T2, NOT across T0..T2).
- **T3:** `answer()` skipped its stat and recorded reader R as let in to `S0`; R read `S1`, appended `R-edit`, saved via rename, and Core merged against `S0` instead of `S1`.
- Likewise, `!other_any && m.len() == 0` cannot rule out pre-daemon holders, handed-off fds swept from `kept`, or `truncate(2)` by path.

`test/stat_race.py` (`--features chaos`, `CHAOS_DROP=0`, `CHAOS_STAT_DELAY_MS=20` between `ev_stat` and `has_writer`) reproduces this deterministically:
- On `bd63e28` (before Step 2): `r_saw_W=True W_cnt=1 R_cnt=1 conflicts=0` — **PASS**
- On `ec7e23e` (rejected): `r_saw_W=True W_cnt=2 R_cnt=1 conflicts=1` (`<<<<<<<` conflict markers, `W-edit` doubled) — **FAIL**
- On `bfa5c70` (fixed Step 2): `r_saw_W=True W_cnt=1 R_cnt=1 conflicts=0` — **PASS**

### Kept fix (`bfa5c70`): what each saved look proves
1. **`answer()` skips `f.1.metadata()` only when `who.is_none()`** (dead-code elimination; `m` was discarded). For every tracked open (`who.is_some()`), **`answer()` ALWAYS re-stats fresh right before `allow(f)`**, overwriting `x.2` and (when sole) `known`.
2. **Immediate unparked `admit()` reuses `ev_stat`'s stamp** when `!again && !had_owed && (!other_any || hw == Some(false))`:
   - `ino` is immutable for an open fd.
   - `x.2` is overwritten by `answer()`'s fresh stat before `allow(f)`, and nothing reads `x.2` while `x.8 > 0` (`born_after_stamp` skips `x.8 > 0`, `others` short-circuits on `x.8 > 0`, `sole_answered_wrote` requires `x.8 == 0`, `ready` runs FIFO so `again` sees the fresh stamp).
   - If the file grew from 0 to >0 between `ev_stat` and `answer()`, `answer()` re-evaluates `peer_wrote` with the fresh `m.len()` and calls `call(*tid)` before `allow(f)`.
3. **Cache `has_writer(&f)` across the park check and `other_any` check on the same open:** only reuses `hw == Some(false)` (if `true`, the open parks and never reaches the second check), where `i_writecount == 0` already proved no existing holder held a writable fd.

**6 alternating quiet pairs (`bd63e28` vs `bfa5c70`; `runnable=1/844`):**

| Round | Old Gate (µs/save) | New Gate (µs/save) | Old Busy | New Busy | Old Rate | New Rate |
|---|---:|---:|---:|---:|---:|---:|
| R1 | 225.92 | 217.29 | 62.0% | 59.6% | 2,746 | 2,745 |
| R2 | 233.30 | 217.23 | 62.0% | 59.8% | 2,656 | 2,751 |
| R3 | 218.95 | 218.07 | 60.1% | 59.9% | 2,747 | 2,748 |
| R4 | 224.77 | 216.81 | 61.8% | 59.6% | 2,751 | 2,748 |
| R5 | 223.04 | 224.33 | 61.2% | 61.2% | 2,743 | 2,728 |
| R6 | 219.46 | 218.12 | 60.4% | 60.0% | 2,753 | 2,751 |
| **Mean** | **224.24** | **218.64 (-2.5%, -5.60 µs, 5/6)** | **61.25%** | **60.02% (-1.23 pp)** | **2,733** | **2,745 (+0.4%)** |
| **Median** | **223.91** | **217.68 (-6.23 µs)** | — | — | — | — |

(A second 6-pair run after adding the `CHAOS_STAT_DELAY_MS` hook had background load spikes `runnable=5/862` in R4–R6; quiet rounds R1–R3 were `220.27 -> 216.48`, `223.94 -> 216.36`, `223.21 -> 223.16`, all-6 mean `238.26 -> 234.77`, 5/6 wins.)

Verified: `test/stat_race.py` PASS; `test/answered.py` 13/13 pass; `test/pool.sh` (4 suites × 3 rounds = 122,880 edits): 0 lost/dup/markers/emptied/rescued/no_holder/conflicts/panics.

---

## 4. Step 3 — G3: Skip `/proc/<tid>/syscall` for brand-new empty files when `!doubled` (`010423a`)

**Rule (`need_open_syscall(doubled, on_main, len, had_holders, peer_wrote)`):**
```rust
doubled || (on_main && (len > 0 || had_holders)) || peer_wrote
```
- **What moment it proves:** evaluated at `admit()` and re-evaluated right before `allow(f)` in `answer()` after `answer()`'s fresh `f.metadata()`. When `false`:
  1. `doubled.get() == false` (no retiring groups and ≥ 200 ms since last rotation),
  2. `m.len() == 0` (so `shard_mark` did not add a shard mark on this open, and `Ev::Opened` is not sent so `WRITE_ONLY` has no `reads` entry),
  3. `!had_holders` (`inside` and `kept` had no other holder for this inode).
- **What can happen after `allow(f)` (group-switch window analysis, confirmed by unit test `empty_reopen_without_identity_across_switch_window`):**
  Suppose thread T is admitted on `old_main` with `x.6 = None` (`len == 0, !had_holders, !doubled`), `allow(old_main)` runs, and BEFORE T exits `fsnotify()`, a group switch adds `new_main` AND another thread B opens the same file before T's second report arrives on `new_main`:
  1. **Private temp file (no thread B):** `!others && !waited` is `true` -> `again = true`, not parked.
  2. **2-thread contention (T writable or B writable):** B sees `others = true` (T in `inside`) and `has_writer = true` -> B **parks** (`waited = true`, `inside` still has only `[T]`, so `others = false` for T). T's second report gets `again = false, doubtful = true`, and is **NOT parked** because `should_park_open` checks `(others || waited && !has_mine)` and both `others` and `!has_mine` are `false`! (A second `DOUBTFUL` entry for T is pushed and cleared on close + 5–50 ms `doubt` sweep; zero wait.)
  3. **2-thread read-only (T `O_RDONLY`, B `O_RDONLY`):** B enters `inside` (`others = true`), `again = false, doubtful = true`, `has_writer = false` -> **NOT parked**.
  4. **3-thread case (T `O_RDONLY`, B `O_RDONLY` in `inside` so `others = true`, plus a 3rd writer C arriving so `has_writer = true`):** T's second report **does park behind B** for at most `patience` (500 ms or until B closes) — no lost edit, and identical to quiet sharded opens (which also have `x.6 = None`).

**6 alternating quiet pairs (`6488699` vs `010423a`; `runnable=1/854`):**

| Round | Old Gate (µs/save) | New Gate (µs/save) | Old Busy | New Busy | Old Rate | New Rate |
|---|---:|---:|---:|---:|---:|---:|
| R1 | 213.69 | 212.23 | 58.8% | 57.9% | 2,751 | 2,728 |
| R2 | 215.09 | 206.95 | 59.0% | 57.0% | 2,744 | 2,752 |
| R3 | 217.54 | 210.19 | 59.8% | 57.9% | 2,750 | 2,753 |
| R4 | 216.17 | 206.91 | 59.5% | 57.0% | 2,753 | 2,753 |
| R5 | 215.43 | 211.28 | 59.2% | 58.0% | 2,746 | 2,746 |
| R6 | 213.42 | 208.56 | 58.6% | 57.4% | 2,747 | 2,750 |
| **Mean** | **215.22** | **209.35 (-2.7%, -5.87 µs, 6/6)** | **59.15%** | **57.53% (-1.62 pp)** | **2,749** | **2,747 (-0.1%)** |
| **Median** | **215.26** | **209.38 (-5.88 µs)** | — | — | — | — |

**Cumulative 6 alternating pairs (`main adf6d99` vs `010423a`, Steps 1–3):**

| Round | `main` Gate (µs/save) | `010423a` Gate (µs/save) | `main` Busy | `010423a` Busy | `main` Rate | `010423a` Rate | Load |
|---|---:|---:|---:|---:|---:|---:|---|
| R1 | 295.88 | 209.53 | 79.9% | 57.6% | 2,701 | 2,748 | 2.34(1/857) |
| R2 | 297.36 | 231.78 | 80.5% | 63.7% | 2,707 | 2,748 | 3.16(2/861) |
| R3 | 304.59 | 235.88 | 82.1% | 64.7% | 2,694 | 2,743 | 3.16(20/904) |
| R4 | 300.13 | 213.01 | 81.2% | 58.7% | 2,707 | 2,755 | 3.23(2/1203) |
| R5 | 296.64 | 211.16 | 80.2% | 58.0% | 2,703 | 2,749 | 3.77(1/857) |
| R6 | 297.31 | 214.58 | 80.6% | 59.1% | 2,711 | 2,756 | 3.55(1/851) |
| **Mean (all 6)** | **298.65** | **219.32 (-26.6%, -79.3 µs, 6/6)** | **80.75%** | **60.30% (-20.5 pp)** | **2,704** | **2,750 (+1.7%)** | |
| **Mean (quiet R1,R4–R6)** | **297.49** | **212.07 (-28.7%, -85.4 µs)** | **80.48%** | **58.35% (-22.1 pp)** | **2,706** | **2,752 (+1.7%)** | |

Verified:
- Unit tests: `empty_new_file_skips_open_syscall_only_when_not_doubled` & `empty_reopen_without_identity_across_switch_window` PASS.
- `test/empty_switch.py`: 640 atomic-rename edits + 6 contended empty-file threads across **14 forced group switches**, 0 lost, 0 dup, 0 markers, 0 conflicts, 0 unanswered, 0 rescued, 0 panics.
- `test/answered.py`: 13/13 pass.
- `test/pool.sh` (4 suites × 3 rounds = 122,880 edits): 0 lost/dup/markers/emptied/rescued/no_holder/conflicts/panics.

---

## 5. Measurement of `/proc/<pid>/fd` Scans on `010423a` (Pre-G2 Gate)

Before writing any G2 code, we instrumented `010423a` (`g3_prof`, zero behavior change — still runs `left_with` unconditionally and cross-checks our proposed G2 predicate against `left_with`'s actual answer) across 2,560-edit workloads:

| Workload | FS | Rate (edits/s) | Gate active (ms) | `left_with` (ms / calls) | `left_with` (µs/save, scans/save) | `left_with` Gate % | `has_writer` cost (ms / µs/save) | Est. net saving (µs/save) | G2 eligible / total | Disagreements vs `/proc` |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `claude` (`GAP=0`, `POOL_THREADS=8`) | tmpfs | 2,745 | 492.82 | 118.48 ms (2,418) | **46.28 µs** (0.94/save) | **24.0%** | 6.57 ms (2.57 µs) | **~43.7 µs/save** | 2,418 / 2,418 (100.0%) | **0** |
| `claude` (`GAP=2`, `POOL_THREADS=8`) | tmpfs | 2,524 | 518.09 | 124.31 ms (2,457) | **48.56 µs** (0.96/save) | **24.0%** | 7.03 ms (2.75 µs) | **~45.8 µs/save** | 2,457 / 2,457 (100.0%) | **0** |
| `claude` (`GAP=0`, `POOL_THREADS=8`) | btrfs | 1,199 | 1,241.61 | 821.15 ms (2,253) | **320.76 µs** (0.88/save) | **66.1%** | 7.16 ms (2.80 µs) | **~318.0 µs/save** | 2,251 / 2,253 (99.9%) | **0** |
| `claude` (`GAP=2`, `POOL_THREADS=8`) | btrfs | 1,192 | 1,150.18 | 726.21 ms (2,222) | **283.68 µs** (0.87/save) | **63.1%** | 7.27 ms (2.84 µs) | **~280.8 µs/save** | 2,217 / 2,222 (99.8%) | **0** |
| `claude-look` (`GAP=2`, foreign looker) | btrfs | 1,160 | 1,171.90 | 760.78 ms (2,243) | **297.18 µs** (0.88/save) | **64.9%** | 7.50 ms (2.93 µs) | **~294.3 µs/save** | 2,238 / 2,243 (99.8%) | **0** |
| `rename` (`POOL=1`, `GAP=2`) | btrfs | 2,523 | 371.82 | 118.03 ms (2,560) | **46.11 µs** (1.00/save) | **31.7%** | 8.20 ms (3.20 µs) | **~42.9 µs/save** | 2,560 / 2,560 (100.0%) | **0** |
| `mixed` (`POOL=1`, `GAP=2`) | btrfs | 2,536 | 353.66 | 116.75 ms (2,560) | **45.61 µs** (1.00/save) | **33.0%** | 4.33 ms (1.69 µs) | **~21.1 µs/save** | 1,279 / 2,560 (50.0%) | **0** |

Rejection counts (cases sent to `/proc` `left_with`):
- `claude` (tmpfs): 0 rejected.
- `claude` (btrfs, `GAP=2`): 5 rejected (`notw=1` `own_fput` `FAN_CLOSE_NOWRITE`, `diffp=1` `own_fput` `FAN_CLOSE_WRITE`, `hw=3` `has_writer == true`).
- `claude-look` (btrfs, `GAP=2`): 5 rejected (`notw=1`, `diffp=1`, `hw=3`).
- `rename POOL=1`: 0 rejected.
- `mixed POOL=1`: 1,281 rejected (`nonemp=1,280` in-place saves on non-empty files -> kept on `/proc`, `diffp=1`).

**Conclusion:** G2 comfortably clears the 15 µs/save threshold on **every** pooled workload: **~44 µs/save** on tmpfs (`-21%` of remaining Gate) and **~280–318 µs/save** on btrfs (`-63–66%` of remaining Gate, where `/proc/<pid>/fdinfo` is currently cutting `claude` throughput in half from ~2,500 to ~1,195 edits/s!).

---

## 6. Proposal for Step 4 — G2 (Awaiting Review Before Writing Code)

### 6.1 Proposed Fast-Path Rule (`same_proc_sole_new_close`)

On a `!of(ev.pid)` close where `inside` or `kept` has `ino`, bypass `left_with` (`/proc/<pid>/fdinfo/*`) and attribute directly to `all[0]` **if and only if ALL 10 conditions hold** (every other case runs the existing `left_with` / `heir` `/proc` path unchanged, and we count fast hits vs `/proc` fallbacks):

1. **`wrote_ev`**: event is `FAN_CLOSE_WRITE` (never `FAN_CLOSE_NOWRITE`).
2. **`inside[ino].len() == 1 && !kept.contains_key(&ino)`**: `all[0]` is the sole tracked open record for `ino` (`all.len() == 1`, not expired to `kept`).
3. **`sole_answered`**: `all[0].5 == 0` (`owed == 0`) and `cur_stamp != all[0].6` (`all[0]` was already answered and the file has been written since `all[0]` opened it).
4. **`all[0].6.3 == 0` (opened at 0 bytes)**: `all[0]` opened a 0-byte file, so `all[0]` is never an `O_RDONLY` read record of prior content (`Ev::Opened` was never sent for `all[0]`), and `shard_mark` did not run on `all[0]`.
5. **`mp > 0 && mp == all[0].1` (exact same process)**: the closing thread `ev.pid` belongs to the exact same process (`main_of`) as `all[0]` (excludes `gate_tid`/`own_fput`, forked children, and foreign `/proc` lookers).
6. **`!had`**: no matching entry in `taken`.
7. **`!overlap.get() && inside[ino][0].10 == switch_epoch`**: no retiring groups, no `heard` overlap, and no group switch since `all[0]` was admitted.
8. **`m.nlink() <= 1`**: no hardlink outside the watched tree.
9. **`m.created().ok().is_some_and(|b| b > daemon_btime)`**: the inode's birth time is strictly newer than `daemon_btime` (recorded after `core.adopt(&root)` and `watch_fd(fan, staging_fd)` finish, using a sentinel file's `btime` or `SystemTime::now() + 20 ms`), ruling out any pre-daemon fd even across coarse 4 ms btime ticks. On filesystems without `btime`, `m.created()` returns `Err` -> falls back to `/proc`.
10. **`!has_writer(&f)`**: `fcntl(F_SETLEASE, F_RDLCK)` succeeds right now (and is immediately unlocked), proving kernel `inode->i_writecount == 0` across the entire system.

### 6.2 Which Moment Each Saved Look Proves, and What Can Happen Between Then and Use

- **Moment of proof (`T_close`):** inside `gate()` while handling `FAN_CLOSE_WRITE`, immediately before setting `by = all[0].0; who = all[0].3.clone()` and removing `all[0]` from `inside[ino]` (same function, ~20 lines later, zero syscalls or awaits in between except `slurp_raw` after removal).
- **`!has_writer(&f)` (`F_SETLEASE(F_RDLCK)`):** proves `inode->i_writecount == 0` at `T_lease`. Nothing on `gate()`'s thread runs between `T_lease` and removing `all[0]`. Any new `open(O_WRONLY/O_RDWR)` arriving concurrently in the kernel blocks in `FAN_OPEN_PERM` (cannot modify the file before `gate()` answers it in a later batch) and will be a new `Inside` record, never `all[0]`.
- **`btime > daemon_btime`:** proves the inode was allocated strictly after all fanotify directory watches were installed (`core.adopt` + `watch_fd`), so no pre-daemon descriptor can exist on `ino`. (An NTP backward clock step only makes `b > daemon_btime` false -> safe `/proc` fallback.)
- **`all.len() == 1 && !kept.contains_key(&ino)` + `!overlap && epoch == switch_epoch` + `opened_empty` + `nlink <= 1`:** proves no second watched `open()` of `ino` has been admitted into `inside` or `kept` since `ino` was born (and no `again = true` could have collapsed a second open into `all[0]` because `all[0]` was opened empty on `main` without `shard_mark` and no group switch occurred since).
- **`sole_answered` (`owed == 0 && cur_stamp != opened_stamp`):** proves `all[0]` already returned from `open()` and wrote to `ino` before `T_close`.

### 6.3 Exhaustive List of Ways a Close Can Be Attributed to the Wrong Holder (and How G2 Handles Each)

| # | Hazard / Historical Bug Class | How G2 handles it |
|---|---|---|
| 1 | **Thread A holds a second open of the same file (`O_RDONLY` + `O_WRONLY`, or two `O_RDWR`s) and thread B closes one** *(historical lost-edit bug)* | Second watched `open()` enters `inside[ino]` -> `all.len() >= 2` -> **Condition 2 fails -> `/proc`**. If the second open is still blocked in `parked`: if writable, `i_writecount > 0` -> **Condition 10 fails -> `/proc`**; if `O_RDONLY`, its fd is not installed yet so `/proc` also sees `!contains_key` and attributes the completed write-close to `all[0]`. |
| 2 | **`dup()` / `dup2()` / `fcntl(F_DUPFD)` of the writable fd; thread B closes one copy while thread A still writes to the other** | `dup()` shares the writable `struct file` -> `i_writecount >= 1` -> **`has_writer(&f) == true` -> Condition 10 fails -> `/proc`** (marks `"somebody is writing"`). Note Linux ignores `O_ACCMODE` in `fcntl(F_SETFL)`, so a writable `struct file` cannot be downgraded to `O_RDONLY`. |
| 3 | **Thread A opened a non-empty project file (`O_RDONLY` or `O_RDWR`), another thread saves/closes** *(historical lost-edit bug)* | `all[0].6.3 > 0` -> **Condition 4 fails -> `/proc`**. (All 1,280 in-place saves in `mixed POOL=1` stay on `/proc`.) |
| 4 | **Pre-daemon descriptor still open on `ino`** | `btime <= daemon_btime` -> **Condition 9 fails -> `/proc`**. |
| 5 | **Child process inherited the fd via `fork()` without `O_CLOEXEC`** | While child holds writable fd, `has_writer == true` (**Condition 10 -> `/proc`**); when child closes it, `mp (child) != all[0].1 (parent)` (**Condition 5 -> `/proc`**, handled by `heir`). |
| 6 | **Foreign `/proc/<pid>/fd` looker (`lsof`, `htop`, another `swarmd`) or `gate_tid` (`own_fput`) steals `__fput()`** *(historical lost-edit bug)* | Looker has `mp != all[0].1`, `gate_tid` has `mp == 0` -> **Condition 5 fails -> `/proc`**. |
| 7 | **Earlier writer's late close steals a newly admitted holder's record** *(historical lost-edit bug)* | If newly admitted holder is still owed (`owed > 0`) or stamp has not changed (`cur_stamp == opened_stamp`), `sole_answered` is `false` -> **Condition 3 fails -> `/proc`**. |
| 8 | **Group switch / retiring-group overlap (duplicate close or missed/collapsed open)** | `overlap.get() || epoch != switch_epoch` -> **Condition 7 fails -> `/proc`**. |
| 9 | **Hardlink outside watched tree allows an unwatched `open()`** | `m.nlink() > 1` -> **Condition 8 fails -> `/proc`**. |
| 10 | **`FAN_CLOSE_NOWRITE` (cannot rule out another `O_RDONLY` fd via `F_SETLEASE`)** | `wrote_ev == false` -> **Condition 1 fails -> `/proc`**. |
| 11 | **Residual edge case: unwatched `O_RDONLY` fd opened via `/proc/self/fd/N` or in an unwatched same-FS dir (`.git`) while file was 0 bytes, then renamed into watched dir** | Even here, `i_writecount == 0` guarantees the write is 100% complete and `all[0]` (`opened = 0 bytes`) really was the closed writer, so `Ev::Closed` is exact; the only difference vs `/proc` is that `all[0]` is removed from `inside` rather than lingering while the unwatched `/proc/self/fd/N` `O_RDONLY` fd stays open. (If desired, we can also check whether this edge case matters or requires any extra guard.) |

---

## 7. Step 4 — G2 Implemented & Verified (`9ce4525`)

Implemented as one standalone commit (`9ce4525`) with all five review additions:
1. **3-state `WriterCheck` (`Yes`, `No`, `Unknown`):** `writer_check(&f)` returns `No` **only** when `fcntl(F_SETLEASE, F_RDLCK)` is genuinely granted (and immediately unlocked via `F_UNLCK`), `Yes` on `EAGAIN`, and `Unknown` on any other error (`EINVAL`, `EACCES`, `EOPNOTSUPP`, ...). Both `Yes` and `Unknown` fall back to `/proc`. Unit-tested in `writer_check_three_states_and_g2_rule` (including `/dev/null` → `EINVAL` → `WriterCheck::Unknown`).
2. **`F_SETLEASE` hold duration & `O_WRONLY | O_NONBLOCK` `EWOULDBLOCK` measurement:**
   - Exact hold duration (`F_RDLCK` return → `F_UNLCK` return, 100,000 calls): **min 592 ns, p50 611 ns, p99 665 ns, max 242 µs**.
   - **Raw tight-loop contention** (`lease_bench`, 100,000 back-to-back leases with 0 gap while another thread hammers `open(path, O_WRONLY | O_NONBLOCK)` on the exact same file): `opens_ok = 33,489`, **`ewblock = 35,627`**, `other = 0`. Note that `has_writer(&f)` on `main` already uses `F_SETLEASE(F_RDLCK)` + `F_UNLCK` (and `main.rs:46` already ignores `SIGIO`), so this theoretical ~611 ns window already existed on `main` for every contended open and `OwedWrites` check.
   - **Live daemon tests (`main adf6d99` vs `9ce4525`):**
     - Existing file with a reader open (10,000 `O_WRONLY | O_NONBLOCK` opens): `main` `ok=10,000 ewblock=0`; `9ce4525` `ok=10,000 ewblock=0`.
     - Cross-thread create+write+close on the exact same path (2,000 iterations) while another thread loops `open(path, O_WRONLY | O_NONBLOCK)`: `main` `ok=1,903 ewblock=0`; `9ce4525` `ok=1,998 ewblock=0`.
3. **Double-open of a brand-new empty file by one thread, closed by another (`test/g2_checks.py` on `--features checked`):**
   - Tested 20× `O_CREAT|O_WRONLY` → write → `O_RDONLY` (same thread) → close `fd1` (other thread) AND 20× `O_CREAT|O_WRONLY` → `O_RDONLY` while still 0 bytes → write → close `fd1` (other thread), plus 10× `dup()` mid-write closed by another thread (`SWARM_SHARDS=4`):
   - Result: **`close_with_inside2 = 40/40`** (every second open got its own `Inside` record, so `all.len() == 2` and it went to `/proc`), **`missing_dup_halves = 0`**, **`CHECK = 0`**, **`panics = 0`**.
4. **`--features checked` dual-path cross-check (kept permanently):** runs both `fast_close` and `left_with`/`heir` on every close and logs an exact `"0.0000 CHECK gate g2-close ..."` line on any disagreement. Over **51,200 edits** across 5 live suites (btrfs + ext4) plus `test/g2_checks.py`: **`0` `CHECK` lines**.
5. **Hazard 11** documented directly in the doc comment of `same_proc_sole_new_close`. `watches_ready: Arc<OnceLock<SystemTime>>` is set after `core.adopt(&root)` and `watch_fd(fan, staging_fd)` finish (+ 20 ms margin).

### 7.1 Six Alternating Pairs (`010423a` vs `9ce4525`) on tmpfs, btrfs, and ext4

Workload: `200 files, claude style, POOL_THREADS=8, 64 agents × 40 = 2,560 edits, PAUSE_MS=20, GAP_MS=0`, per-run `flock -o ~/heavy.lock`.

**tmpfs (`/tmp`, `runnable=1/858`):**

| Round | `010423a` Gate (µs/save) | `9ce4525` Gate (µs/save) | `010423a` Busy | `9ce4525` Busy | `010423a` Rate | `9ce4525` Rate |
|---|---:|---:|---:|---:|---:|---:|
| R1 | 200.03 | 168.14 | 55.2% | 45.9% | 2,758 | 2,728 |
| R2 | 202.99 | 169.77 | 55.9% | 45.6% | 2,755 | 2,688 |
| R3 | 203.12 | 169.50 | 56.0% | 46.8% | 2,758 | 2,760 |
| R4 | 201.34 | 169.91 | 55.5% | 46.9% | 2,756 | 2,762 |
| R5 | 207.15 | 170.27 | 57.0% | 47.0% | 2,753 | 2,761 |
| R6 | 206.33 | 174.97 | 56.8% | 48.2% | 2,755 | 2,757 |
| **Mean** | **203.49** | **170.43 (-16.2%, -33.1 µs, 6/6)** | **56.1%** | **46.7% (-9.4 pp)** | **2,756** | **2,743 (-0.5%)** |

**btrfs (`runnable=1/857`):**

| Round | `010423a` Gate (µs/save) | `9ce4525` Gate (µs/save) | `010423a` Busy | `9ce4525` Busy | `010423a` Rate | `9ce4525` Rate |
|---|---:|---:|---:|---:|---:|---:|
| R1 | 469.66 | 170.13 | 58.4% | 24.3% | 1,243 | 1,431 |
| R2 | 473.23 | 170.64 | 39.4% | 24.8% | 833 | 1,455 |
| R3 | 476.09 | 175.03 | 51.0% | 26.6% | 1,072 | 1,517 |
| R4 | 476.37 | 179.52 | 60.4% | 27.4% | 1,267 | 1,526 |
| R5 | 471.31 | 179.65 | 59.4% | 27.4% | 1,260 | 1,525 |
| R6 | 475.23 | 181.63 | 60.0% | 24.9% | 1,262 | 1,373 |
| **Mean** | **473.66** | **176.10 (-62.8%, 2.69×, 6/6)** | **54.8%** | **25.9% (-28.9 pp)** | **1,156** | **1,471 (+27.3%, 6/6)** |

**ext4 (2 GB loopback ext4, `runnable=1/862`):**

| Round | `010423a` Gate (µs/save) | `9ce4525` Gate (µs/save) | `010423a` Busy | `9ce4525` Busy | `010423a` Rate | `9ce4525` Rate |
|---|---:|---:|---:|---:|---:|---:|
| R1 | 500.03 | 154.67 | 33.3% | 11.1% | 665 | 715 |
| R2 | 497.30 | 155.59 | 26.6% | 10.2% | 534 | 655 |
| R3 | 508.85 | 151.92 | 30.7% | 11.0% | 604 | 726 |
| R4 | 503.56 | 151.52 | 31.7% | 11.1% | 629 | 730 |
| R5 | 501.05 | 154.56 | 33.1% | 11.2% | 661 | 723 |
| R6 | 494.71 | 156.76 | 33.0% | 9.0% | 668 | 577 |
| **Mean** | **500.92** | **154.17 (-69.2%, 3.25×, 6/6)** | **31.4%** | **10.6% (-20.8 pp)** | **627** | **688 (+9.7%, 5/6)** |

### 7.2 Cumulative Six Alternating Pairs (`main adf6d99` vs `gate-fast 9ce4525`)

| Filesystem | `main` Gate (µs/save) | `9ce4525` Gate (µs/save) | Speedup | `main` Busy | `9ce4525` Busy | `main` Rate | `9ce4525` Rate | Wins |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| **tmpfs** (all 6, `runnable=1/852`) | 294.24 | **170.83** | **-41.9% (1.72×)** | 79.6% | **47.0%** (-32.6 pp) | 2,706 | **2,750** (+1.6%) | 6/6 Gate, 5/6 rate |
| **btrfs** (all 6, `runnable=1/853`) | 566.64 | **172.10** | **-69.6% (3.29×)** | 66.6% | **23.7%** (-42.9 pp) | 1,176 | **1,380** (+17.3%; R1,2,4,5: 1,553) | 6/6 Gate, 5/6 rate |
| **ext4** (all 6; R5–R6 `runnable=12/883`) | 591.10 | **182.73** | **-69.1% (3.23×)** | 38.4% | **11.6%** (-26.8 pp) | 651 | 641 | 6/6 Gate |
| **ext4** (quiet R1–R4, `runnable=1..2/857`) | 553.99 | **154.57** | **-72.1% (3.58×)** | 36.2% | **10.0%** (-26.2 pp) | 656 | 645 | 4/4 Gate |

### 7.3 Full Verification Matrix on `9ce4525`

| Suite | Scope | Result |
|---|---|---|
| `cargo test --release` | 147 unit/sim + 6 CLI tests (incl. 3-state `writer_check`, G2 rule, G3 switch-window) | **153 passed, 0 failed** |
| `test/g2_checks.py` (`--features checked`) | 40 double-opens of new empty file + 10 `dup()` mid-write | **PASS** (`close_with_inside2=40`, `missing_dup_halves=0`, `CHECK=0`) |
| `test/answered.py` (btrfs) | All 14 cases | **13 ok + 1 skip (`recycled-inode-empty` on btrfs)** |
| `test/answered.py` (ext4) | All 14 cases | **13 ok** (`recycled-inode-empty` had `reused=0` on fresh 2 GB loopback ext4, `stalled=0 emptied=0 taken_empty=0`) |
| `test/stat_race.py` (`--features chaos`) | `CHAOS_STAT_DELAY_MS=20` | **PASS** (`W_cnt=1 R_cnt=1 conflicts=0`) |
| `test/empty_switch.py` | 640 edits + 6 empty contenders across 15 switches | **PASS** (`0 LOST/dup/conflicts/unanswered/rescued`) |
| `test/stall_repro.py` | All 8 cases (incl. `longest-3waiters` on dm-linear) | **8/8 ok** |
| `test/stuck.py` | All 4 cases / 12 checks (33 s dm-linear suspend) | **4/4 ok** |
| `--features checked` under load | 5 suites × 10,240 edits (`btrfs-claude`, `ext4-claude`, `btrfs-rename-p1`, `btrfs-mixed-p1`, `btrfs-claude-look` = 51,200 edits) | **0 `CHECK` lines, 0 LOST/dup/conflicts/panics** |
| `test/chaos.sh` | Seeds 1, 2, 3 (`CHAOS_DROP=20`) + seed 42 (`CHAOS_DROP=3`, 13,760 injected drops) = 16 modes / 163,840 edits | **16/16 PASS** (exact rescue accounting, 0 LOST/dup/conflicts/panics) |
| `test/pool.sh` + `claude-1000` (`RECENT_MS=60000`) on **btrfs** | 6 suites × 10 rounds (614,400 edits) + `claude-1000` × 10 rounds (30,000 edits) = **70 rounds / 644,400 edits** | **70/70 PASS** (0 LOST, 0 dup, 0 markers, 0 emptied, 0 rescued, 0 no_holder, 0 conflicts, 0 panics) |
| `test/pool.sh` + `claude-1000` (`RECENT_MS=60000`) on **ext4** | 6 suites × 10 rounds (614,400 edits) + `claude-1000` × 10 rounds (30,000 edits) = **70 rounds / 644,400 edits** | **70/70 PASS** (0 LOST, 0 dup, 0 markers, 0 emptied, 0 rescued, 0 no_holder, 0 conflicts, 0 panics) |

Branch `gate-fast` is frozen at `9ce4525` + this report and ready to merge after `joined-hard`.

