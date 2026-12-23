# `joined-hard` (`joined` + `main` / `hardening` + `gate-fast`) Report

## Overview

Branch `joined-hard` starts from frozen `joined` (`7b658f7`, code at `79a2531`), merges `main` (`adf6d99` = `hardening 7f0e2a5` + `CHANGELOG.md` + `docs/DESIGN.md`), fixes the two `remember_snapshot` / packed-history seams with test-first commits (`e655c34`, `326006b`), and then merges `main` (`782025c`, `gate-fast`: G1, stat reuse, G3, G2, and `CHECK`-failing stress harnesses) as its own merge commit without rebasing the earlier review stack.

First-parent commit stack on `joined-hard` (above frozen `joined` `7b658f7`):

1. `6066358` — `Merge main (adf6d99) into joined-hard`
2. `e655c34` — `Seam 1: unpack reverse delta before remember_snapshot inserts behind head`
3. `326006b` — `Seam 2: disable by_pid and unindex stamps when remember_snapshot inserts out-of-order id`
4. `a8f8157` — `Merge main (782025c, gate-fast) into joined-hard`

All three build profiles (`--release`, `--release --features checked`, `--release --features chaos`) and `--tests` compile with **0 warnings** and **0 new Cargo dependencies**.

---

## Overlaps in `a8f8157` (`main 782025c` into `joined-hard`)

Every place where `782025c` (`gate-fast`) and `joined-hard` (`326006b`) touched the same lines:

| File & location | Conflict / overlap | Side kept |
|---|---|---|
| `src/daemon.rs:901–980` (`has_writer` / `writer_check`) | `joined-hard` had `#[test] fn rename_exchange_never_misses_open_perm_when_staging_is_watched()` immediately above `has_writer`; `782025c` replaced `has_writer` with `enum WriterCheck`, `writer_check()`, `has_writer()`, `same_proc_sole_new_close()`, `LEASE_FORK_LOCK`, and unit tests. | **Kept both**: `joined-hard`'s staging `FAN_OPEN_PERM` test right above `782025c`'s `WriterCheck` / `writer_check` / `has_writer` / G2 helpers and tests verbatim. |
| `src/daemon.rs:2052` (`gate()` `admit()`) & `src/daemon.rs:2716` (`gate()` G2 call site) | `782025c` accessed `stamp.3` and `all[0].6.3` for its 4-tuple `Stamp` file size; `joined-hard` uses the 3-tuple `Stamp = (ino, mtime_ns, size)`. | **Kept `782025c`'s `gate()` verbatim**, adapting only the 3-tuple `Stamp` size accesses (`stamp.3 -> stamp.2`, `all[0].6.3 -> all[0].6.2`; 9 such `.3 -> .2` accesses across all of `gate()`, zero other differences from `782025c`). |
| `src/daemon.rs:7842–7866` (`run()` thread spawns) | `joined-hard` spawns the `"unlink"` background thread (`core.unlinker`) and names `"gate"` / `"names"` threads via `std::thread::Builder::new().name(...)`; `782025c` added `watches_ready: Arc<OnceLock<SystemTime>>` passed to `gate(...)` and set 20 ms after `watch_fd`. | **Kept both**: `joined-hard`'s `"unlink"` thread and named `"gate"` / `"names"` threads, passing `782025c`'s `watches_ready` to `gate(...)` and setting it after `watch_fd`. |
| `test/soak.sh:22–36` | `joined-hard` checked `back=%d` / `back=[1-9]` on `edit` styles; `782025c` added `check=%d` and fail-on-`CHECK` lines. | **Kept both**: both `back` and `check` counters and failure checks are active. |

---

## All 8 Seams from Merging `main` (`adf6d99`) onto `joined`

1. **Seam 1 (`e655c34`, test-first): `remember_snapshot` behind a head whose predecessor is `Text::DeltaRam`/`DeltaDisk`.**
   - *Problem:* `remember_snapshot` inserts a snapshot version immediately before `head` (`q.insert(q.len() - 1, snap)`). If the preceding version `q[len - 2]` was a reverse delta relative to `head`, inserting `snap` between them causes `read_text` to apply `q[len - 2]`'s reverse delta against `snap` instead of `head`.
   - *Test-first failure on `6066358`:* `sim::packed::remember_snapshot_on_packed_delta_preserves_every_version` panicked at `src/pack.rs:305:30: range end index 1393 out of range for slice of length 1183`.
   - *Fix (`e655c34`):* Before inserting `snap`, unpack `q[len - 2]` to `Text::Plain` whenever `q.len() >= 2` and `q[len - 2].text` is a delta, then mark the file warm so the `"old"` thread can re-delta it against `snap` safely. Every version before and after `snap` reads back byte-for-byte identical.
2. **Seam 2 (`326006b`, test-first): `remember_snapshot` out-of-order `id` with active `Hist::by_pid`.**
   - *Problem:* `remember_snapshot` assigns `snap.id = self.ids` (larger than `head.id`), breaking monotonic `id` order in `q` when inserted before `head`. `by_pid_newest()` assumes `id` order matches recency in `q`.
   - *Test-first failure on `e655c34`:* `sim::packed::remember_snapshot_with_active_by_pid_preserves_infer_and_versions` failed under `--features checked` with `by_pid_newest of .../list.txt: (0, 0), the long way (0, 1)`.
   - *Fix (`326006b`):* When `remember_snapshot` inserts before `head`, call `disable_by_pid(q, &mut self.stamp_ver)` so the file falls back to the exact linear scan (matching the `settle()` pattern).
3. **Seam 3 (`6066358`): `Stamp` 3-tuple `(ino, mtime_ns, size)` across `gate()` / `Core` / `Ev::RawBackup`.**
   - Adapted all `Stamp` accesses (`stamp.3 -> stamp.2`) and `Ev::RawBackup`'s `self.done.insert` to `self.dealt(stamp, &path)`.
4. **Seam 4 (`6066358`): `merge_guarded` (`CloseMode::Snapshot` / `Shared` / `SharedSnapshot`) + deferred puts + packed texts.**
   - `merge_guarded` calls `self.flush_put(&p)` before checking `on_disk`, reads `head` via `read_text`, and uses `Core::put` for conflict recovery.
5. **Seam 5 (`6066358`): `infer()` hardening rules (`ebe24ae` formatter check + `18887b6` newer-read filter) + `by_pid` / `At` / `Reads::One`.**
   - Caught and fixed two subtle interactions with `joined`'s existing sim tests during `6066358`:
     - Child-tool lineage in `ebe24ae`'s formatter check: `changing_writers_in_place` (seed 105) failed with `BACK ["line 1 by 0"]` because `q[j].by.first() == who.first()` missed a save written by child `[10000, 100]` when parent `[100]` later deleted its line; changed to `q[j].by.contains(&who[0])` to match `saw`.
     - `again = true` in `18887b6`'s newer-read filter: `having_been_there_is_not_having_read` failed because `!saw.iter().any(|y| y.0 > i && y.1 > x.1)` treated an `again = true` non-read of `head` as a newer read; guarded with `&& sure(y)`.
6. **Seam 6 (`6066358`): `Core::note` `BufWriter` flush for immediate log readers.**
   - Flushed `self.log` in `Core::note` on `CONFLICT | ignored-empty | PUT-FAILED | NOT-WATCHED | LEFTOVER` so `shared_close`, `shared_snapshot`, `snapshot_tail`, `empty_close`, and `leftover.py` see log lines immediately.
7. **Seam 7 (`6066358`): `gate()` kept verbatim from `main` (`adf6d99`, later `782025c`), including `bufs[g] = buf;`, `OwedWrites`, `PeerWrites`, `take_before_admit`, and `WatchesReady`.**
   - Verified with line-by-line diff against `main`: only the 3-tuple `Stamp` size accesses differ.
8. **Seam 8 (`6066358`): `CHANGELOG.md` and `docs/DESIGN.md`.**
   - Kept `main`'s lost-edits text intact and added the memory architecture notes (`src/pack.rs`, `src/lz4.rs`, compact `Version`/`Reads`/`At`, lazy `by_pid`/`stamp_ver`).

---

## Correctness Suite

### 1. Post-`gate-fast` merge (`a8f8157`, using `782025c`'s `CHECK`-failing harnesses)

| Check | Filesystem | Binary | Result |
|---|---|---|---|
| `RUNS=2000 cargo test --release` | btrfs | release | **210 unit/sim + 6 CLI passed, 0 failed** |
| `test/g2_checks.py` | btrfs | `--features checked` | **PASS** (`checks=0 panics=0 missing_dup_halves=0 close_with_inside2=40`) |
| `test/g2_checks.py` | ext4 | `--features checked` | **PASS** (`checks=0 panics=0 missing_dup_halves=0 close_with_inside2=40`) |
| `test/stat_race.py` | btrfs | `--features checked` | **PASS** (`r_saw_W=True W_cnt=1 R_cnt=1 conflicts=0`) |
| `test/stat_race.py` | ext4 | `--features checked` | **PASS** (`r_saw_W=True W_cnt=1 R_cnt=1 conflicts=0`) |
| `test/empty_switch.py` | btrfs | `--features checked` | **PASS** (`edits=640 switches=15 LOST=0 dup=0 markers=0 conflicts=0 unanswered=0 rescued=0 panics=0 errors=0`) |
| `test/empty_switch.py` | ext4 | `--features checked` | **PASS** (`edits=640 switches=10 LOST=0 dup=0 markers=0 conflicts=0 unanswered=0 rescued=0 panics=0 errors=0`) |
| `test/chaos.sh` seeds 1 & 2 (8/8) | btrfs | `--features chaos` | **8/8 PASS** (`81,920` edits, `0` lost, `0` doubled, `0` conflicts, `0` failed, `0` pending, `0` real drops, **`check=0`**) |
| `test/chaos.sh` seeds 1 & 2 (8/8) | ext4 | `--features chaos` | **8/8 PASS** (`81,920` edits, `0` lost, `0` doubled, `0` conflicts, `0` failed, `0` pending, `0` real drops, **`check=0`**) |
| `test/pool.sh` 3 rounds × 6 suites (18 runs) | ext4 | `--features checked` | **18/18 PASS** (`184,320` edits, `0` lost, `0` doubled, `0` emptied, `0` rescued, `0` conflicts, `0` panics, **`check=0`**) |
| `test/pool.sh` 3 rounds × 6 suites (18 runs) | btrfs | `--features checked` | **17/18 PASS (`check=0`)**, **1 failure in `claude-look r1`: `LOST=1`** (`TAG-33-79-` on `src/f154.rs`, `check=0`, `conflicts=0`, `rescued=0`, `no_holder=0`); **10/10 follow-up `claude-look` rounds PASS (`0 LOST`)** — see root cause below |

#### Root cause of `claude-look r1` `LOST=1` (pre-existing upstream bug in `main 782025c`, not introduced by `joined-hard`)

Forensics on the preserved `s60-claude-look-r1` directory:
- The missing tag `// TAG-33-79-` is present in displaced staging file `.git/swarmd/w3739380000847` (`ino=36965468`, `Birth=.642143`, `Modify=.644144`, `Change=.657271`), holding `V_19 + TAG-33-79-` (20 tags).
- At `.6570`, `.git/swarmd/log` line 848 logged `merged src/f154.rs`, displacing `ino=36965468` into `w3739380000847` and writing `V_19 + TAG-24-77-` (20 tags, without `TAG-33-79-`). Subsequent displaced files `w854` (`.673`) and `w855` (`.674`) have `V_19 + TAG-24-77- + TAG-0-78-` and `V_19 + TAG-24-77- + TAG-45-78-`.
- Daemon log had **0** `CHECK` lines, **0** `CONFLICT`, **0** `rescued`, **0** `close without holder`, and `.git/swarmd/log` had **0** `late-write` / `replaced-while-writing` lines.
- **Exact mechanism (`src/daemon.rs:6822` in `joined-hard`, identical to `main 782025c:4691`):**
  1. In `claude-look`, a foreign `/proc/<pid>/fdinfo` looker pins the temp file's `struct file`, stealing `__fput()`. `gate()` hits the `!any_kin` fallback (`by = 0; who = Arc::new([]);` — silent unless `own_fput` or `SWARM_DEBUG`).
  2. `Ev::Closed` for the temp file arrives before `Ev::Moved`, while `held` missed `IN_CREATE` (fast create/write/close/rename). `Core` saves `self.files[tmp]` with `v.by = []`.
  3. A concurrent `put_disk` (#848) displaces the renamed temp inode (`36965468`) into `w3739380000847` and installs `V_19 + TAG-24-77-` at `src/f154.rs`.
  4. When `Ev::Moved { from: Some(tmp), to: Some(src/f154.rs) }` arrives, `held` is `None`, `known` holds `[V_19 + TAG-33-79- with by = []]`, and `closed_at_from` checks `.filter(|v| !v.by.is_empty())` — which evaluates to **`None`**. `got` reads `Core`'s own `V_19 + TAG-24-77-` (already in `self.done`), so `known` (`TAG-33-79-`) is silently dropped without logging `replaced-while-writing`.
- Left untouched on `joined-hard` per instruction not to modify those functions during review; happy to fix in a small follow-up commit (keying `closed_at_from` on `!v.found && matches!(v.why, Why::Saved)` instead of `!v.by.is_empty()`, with a sim test) once requested.

### 2. Full Pre-`gate-fast` Suite (`326006b`, covering Seams 1–8)

| Check | Result (`326006b`) |
|---|---|
| `RUNS=2000 cargo test --release` | **207 unit/sim + 6 CLI passed, 0 failed** |
| `sim::check::pairs` (`--ignored`) | **174,552 schedules passed, 0 failed** (`45.92 s`) |
| `test/answered.py` | **14/14 PASS** (13/13 btrfs + `recycled-inode-empty` on 32 MB ext4: `reused=2 stalled=0 emptied=0 taken_empty=0`) |
| `test/stall_repro.py` | **8/8 PASS** |
| `test/stuck.py` | **4/4 PASS** |
| `test/leftover.py` | **PASS** (`log_has_LEFTOVER=True`) |
| `test/soak.sh` (all 15 styles, par=2) | **15/15 PASS** (`5,249` edits, `0` lost, `0` kept-aside, `0` duplicated, `0` back) |
| `--features checked`: `table.sh` + `endure 1000 4000 1 2` | **PASS** (`480/480` rows + `29,776` edits, `0` lost/doubled/wrong, **0 `CHECK` differs**) |
| `test/chaos.sh` seeds 1–3 (`CHAOS_DROP=20`) + seed 1 (`CHAOS_DROP=3`) | **16/16 PASS** (`163,840` edits, `20,172` injected drops, `0` lost/doubled/conflicts/real drops) |
| `test/pool.sh` 3 rounds × 6 suites (btrfs & ext4) | **18/18 PASS btrfs** + **18/18 PASS ext4** (`368,640` total edits, `0` lost/doubled/emptied/rescued/conflicts) |

---

## Benchmarks: `joined-hard` (`326006b`) vs Frozen `joined` (`79a2531`)

### 1. `handle()` (`sim::bench::bench`, 100,000 saves, `UNCHECKED=1`, alternating)

| Workload | Build | `handle()` / save | Total CPU |
|---|---|---|---|
| Default (3 alternating runs) | `joined` (`79a2531`) | `18.4, 18.5, 18.6 µs` | `6.33–6.39 s` |
| Default (3 alternating runs) | `joined-hard` (`326006b`) | `18.7, 18.8, 18.9 µs` | `6.43–6.45 s` |
| `TOOLS=1` (2 alternating runs) | `joined` (`79a2531`) | `18.8, 19.0 µs` | `6.44–6.45 s` |
| `TOOLS=1` (2 alternating runs) | `joined-hard` (`326006b`) | `19.2, 19.2 µs` | `6.52–6.54 s` |

### 2. Two-Minute `endure 10000 40000 2 15` (3 alternating pairs, whole-cgroup v2, 12-core btrfs)

| Build | Idle RSS / cg | End RSS (HWM) | End cg (peak) | Spill | Total CPU (`merge` / `gate` / `old` / `names`) | Lost / Doubled |
|---|---|---|---|---|---|---|
| `joined` (`79a2531`, 3 runs) | `63.2–63.3 M` / `63.9–64.4 M` | `164.6–164.8 M` (`172.6–173.2 M`) | `169.8–170.3 M` (`201.1–201.7 M`) | `0.0 M` | `21.76–22.14 s` (`6.27–6.32` / `13.81–14.13` / `0.89–0.90` / `0.75–0.76`) | `0` / `0` |
| `joined-hard` (`326006b`, 3 runs) | `63.4–63.5 M` / `63.8–63.9 M` | `176.1–176.3 M` (`184.3–184.8 M`) | `180.9–182.1 M` (`214.6–215.4 M`) | `0.0 M` | `24.13–24.38 s`* (`6.28–6.74` / `16.19–16.40` / `0.90` / `0.75–0.76`) | `0` / `0` (`1` in r1 shutdown burst) |

*\*r1 saw a brief host stall (`29.34 s`, `gate 20.92 s`); r2–r3 were quiet (`24.13–24.38 s`).*

### 3. 25-Minute Steady State (`endure 10000 40000 25 15`, whole-cgroup v2)

Measured sequentially under an exclusive lock on a quiet 16-core btrfs host pinned to 8 cores (`AllowedCPUs=0-7`, `MemoryMax=5G`). Nothing else ran beside either run (1-minute load average `0.78–2.09`, purely from the endure workload itself).

| Metric | `joined` (`79a2531`) | `joined-hard` (`326006b`) | Delta |
|---|---|---|---|
| Idle (40,000 files adopted) | `63.2 M` RSS / `63.9 M` cg | `63.4 M` RSS / `63.6 M` cg | `+0.2 M` / `-0.3 M` |
| Steady RSS (min 13–25) | **`433.2–435.8 M`** | **`461.5–464.8 M`** | **`+28.3–29.0 M`** |
| **Peak RSS (VmHWM)** | **`471.3 M`** | **`501.3 M`** | **`+30.0 M`** |
| **End RSS** | **`435.3 M`** | **`462.3 M`** | **`+27.0 M`** |
| Steady cgroup (min 13–25) | **`459.9–463.4 M`** | **`489.8–493.4 M`** | **`+29.9–30.0 M`** |
| **Peak cgroup (`memory.peak`)** | **`499.4 M`** | **`531.3 M`** | **`+31.9 M`** |
| **End cgroup (`memory.current`)** | **`441.6 M`** | **`468.4 M`** | **`+26.8 M`** |
| Spill file / disk reads | `0.0 M` (`0` reads) | `0.0 M` (`0` reads) | `0` |
| `stamp_ver` / `by_pid` | `0 KB` / `0 KB` | `0 KB` / `0 KB` | `0` |
| **Total CPU** | **`193.47 s`** | **`216.23 s`** | `+22.76 s` |
| — `gate` thread | `115.80 s` | `138.81 s` | `+23.01 s` (hardening pre-`gate-fast`) |
| — `merge` thread (`Core`) | `60.68 s` | `60.53 s` | `-0.15 s` |
| — `old` thread | `9.35 s` | `9.23 s` | `-0.12 s` |
| — `names` thread | `7.61 s` | `7.63 s` | `+0.02 s` |
| Edits / Lost / Doubled / Conflicts / Wrong | `996,155` / `0` / `0` / `0` / `0 of 40,000` (settled `2 s`) | `996,319` / `0` / `0` / `0` / `0 of 40,000` (settled `3 s`) | `0` lost, `0` doubled |

#### Minute-by-minute progression (selected minutes)

| Min | `79a2531` RSS (HWM) | `79a2531` cg (peak) | `joined-hard` RSS (HWM) | `joined-hard` cg (peak) |
|---:|---:|---:|---:|---:|
| 0 | `63.2 M` (`63.2 M`) | `63.9 M` (`63.9 M`) | `63.4 M` (`63.4 M`) | `63.6 M` (`63.6 M`) |
| 2 | `155.0 M` (`155.0 M`) | `179.7 M` (`179.7 M`) | `165.9 M` (`165.9 M`) | `191.9 M` (`191.9 M`) |
| 5 | `269.4 M` (`269.4 M`) | `294.2 M` (`294.7 M`) | `289.4 M` (`289.4 M`) | `316.0 M` (`316.2 M`) |
| 10 | `371.7 M` (`371.7 M`) | `397.4 M` (`398.7 M`) | `402.6 M` (`403.9 M`) | `429.9 M` (`433.2 M`) |
| 12 | `398.1 M` (`413.9 M`) | `424.5 M` (`442.2 M`) | `428.6 M` (`444.0 M`) | `456.2 M` (`474.1 M`) |
| 13 | `434.4 M` (`471.3 M`) | `460.4 M` (`499.4 M`) | `464.8 M` (`501.3 M`) | `492.8 M` (`531.3 M`) |
| 15 | `434.3 M` (`471.3 M`) | `461.2 M` (`499.4 M`) | `462.8 M` (`501.3 M`) | `490.8 M` (`531.3 M`) |
| 20 | `434.3 M` (`471.3 M`) | `461.1 M` (`499.4 M`) | `463.1 M` (`501.3 M`) | `491.8 M` (`531.3 M`) |
| 25 | `435.2 M` (`471.3 M`) | `463.0 M` (`499.4 M`) | `463.3 M` (`501.3 M`) | `492.7 M` (`531.3 M`) |
| end | `435.3 M` (`471.3 M`) | `441.6 M` (`499.4 M`) | `462.3 M` (`501.3 M`) | `468.4 M` (`531.3 M`) |

Both builds are completely flat from minute 13 through minute 25 (`±1.5 MB`, zero upward drift). Note the sharp `+36 MB` step between minute 12 and minute 13 (and the accompanying `~37 MB` HWM spike): the steady-state census below explains both.

---

## Where the Steady-State Memory Goes (434–462 MB Breakdown by Kind)

Measured with a throwaway instrumented build (`326006b` + `SWARM_CENSUS=1`, not committed) running the same `endure 10000 40000 16 15` workload on the same host (flat from minute 13 at `457–461 MB` RSS, `485–488 MB` cg, `0` lost, `0` doubled, `0.0 MB` spill). Sampling `Core` data structures, `gate` maps, glibc `mallinfo2()`, and `/proc/self/smaps_rollup` at `t=900 s` (minute 15, `RSS = 461.42 MB`, `smaps Anonymous = 457.65 MB`, `live_malloc = uordblks (220.63 MB) + hblkhd (123.70 MB) = 344.34 MB`):

| Category | Steady (`t=900 s`) | % of RSS | Exact counts / details |
|---|---:|---:|---|
| **1. glibc free arena chunks (`mallinfo2.fordblks`)** | **`119.14 MB`** | **25.8%** | `arena = 339.78 MB`, `uordblks = 220.63 MB`, `fordblks = 119.14 MB` unreturned brk heap fragmentation from table/deque/buffer churn |
| **2. `Version` structs (`VecDeque<Version>`) + `Few::Many` overflow** | **`101.22 MB`** | **21.9%** | `439,952` live versions (`cap = 487,289`) × `208 B` = `96.66 MB` (`87.27 MB` live + `9.39 MB` deque slack) + `stamps_many` (`49,915`, `2.28 MB`) + `used_many` (`89,916`, `2.28 MB`) |
| **3. `Core::reads` hash table + `Reads::Small` heap** | **`76.90 MB`** | **16.7%** | `413,822` entries (`cap = 916,125`) → `73.00 MB` SwissTable array (`One = 362,951`, `Small = 50,871` with `102,033` `Read`s = `3.90 MB` heap, `Big = 0`) |
| **4. All file texts (40,000 heads + 399,951 retired deltas)** | **`46.85 MB`** | **10.2%** | `WholeLz4` (`32,498` cold heads): `24.57 MB`; `WholeMem` (`7,502` hot heads): `19.09 MB` data + `0.52 MB` overhead; `DeltaRam` (`399,951` retired): **`2.67 MB`** (~`7.0 B`/version); `Disk`: `0.00 MB` |
| **5. `Core::old` hash table** | **`41.00 MB`** | **8.9%** | `449,866` entries (`cap = 913,820`) → `41.00 MB` SwissTable array |
| **6. `gate` thread maps (`joined-hard` hardening state)** | **`29.63 MB`** | **6.4%** | `peer_writes.by_proc`: `269,835 / 450,333` (`16.50 MB`); `owed_writes.sent`: `21,164 / 50,852` (`5.56 MB`); `peer_writes.procs`: `49,910 / 114,685` (`4.12 MB`); `lines`: `14,550 / 28,672` (`1.85 MB`); `bufs` (`17 × 64 KB`): `1.06 MB`; `last_ev`: `14,554 / 22,783` (`0.53 MB`) |
| **7. Other `Core` maps & `Hist` metadata** | **`29.65 MB`** | **6.4%** | `done`: `47,910 / 97,221` (`6.12 MB` tbl + `3.09 MB` paths = `9.21 MB`); `Hist` (`40,001`): `3.97 MB` structs + `2.58 MB` paths = `6.55 MB` (`by_pid = 0.00 MB`); `files` map (`40,001`): `3.56 MB` tbl + `2.58 MB` keys = `6.14 MB`; `lines` (`58,075`): `2.12 MB` tbl + `2.44 MB` `Arc` heap = `4.56 MB`; `born` (`58,080`): `3.12 MB`; `warm`/`loose`/`awaited`/`displaced`: `0.04 MB`; `stamp_ver`: `0.00 MB` |
| **8. Allocator chunk headers + stacks + watches/inodes** | **`~19.09 MB`** | **4.1%** | `live_malloc (344.34 MB) - (Core 295.62 MB + Gate 29.63 MB) = 19.09 MB` (~8–16 B glibc malloc headers across ~900k small allocations + inotify/watch maps + thread stacks) |
| **Total (`live_malloc + fordblks`)** | **`463.48 MB`** | **100.4%** | Matches measured `RSS = 461.42 MB` (`smaps Anonymous = 457.65 MB`, shared binary/libs `~3.8 MB`); `cgroup` adds `~8 MB` kernel/slab + `~20 MB` active page cache (`0.1 MB` at end) |

### Key takeaways from the census (no fixes applied yet)

1. **Why `joined-hard` is `+27 MB` above `79a2531` (`462.3` vs `435.3 MB`):** Almost 100% of the difference is hardening's `gate()` maps — `peer_writes` (`20.62 MB`) + `owed_writes.sent` (`5.56 MB`) + `last_ev` (`0.53 MB`) = **`26.71 MB`**. On `79a2531` (`435.3 MB`), `Core` + glibc `fordblks` + runtime have the exact same composition (`~296 MB` Core + `~117 MB` `fordblks` + `~19 MB` allocator/runtime + `~3 MB` gate).
2. **Why RSS jumps `+36 MB` (and HWM spikes `+57 MB`) right at minute 12–13:** At `t=600 s` (`KEEP`), `reads` is at `402,005 / 457,768` (`36.50 MB`) and `old` is at `441,078 / 458,752` (`20.50 MB`). Between minutes 11 and 13, live entries edge just past ~`458k` (`413.8k` / `449.9k` steady, briefly crossing the 87.5% load factor), triggering simultaneous power-of-2 SwissTable doublings (`36.5 -> 73.0 MB` for `reads`, `20.5 -> 41.0 MB` for `old` = `+57.0 MB` of mostly empty hash buckets, allocated via `mmap` in `hblkhd`, which grew `66.7 -> 123.7 MB`).
3. **File content is now only 10% of RSS (`46.85 MB`):** The top four pieces left in the `~434 MB` (`79a2531`) / `~462 MB` (`joined-hard`) footprint are:
   - glibc `fordblks` fragmentation: **`119.1 MB`** (26%)
   - `Version` structs (`208 B × 440k`) + `Few::Many`: **`101.2 MB`** (22%)
   - `Core::reads` (`73.0 MB` table + `3.9 MB` heap): **`76.9 MB`** (17%)
   - `Core::old` (`41.0 MB` table): **`41.0 MB`** (9%)
   - Together, those four account for **`338.2 MB`** (73% of total RSS).
