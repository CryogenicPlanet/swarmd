# `joined-hard` (`joined` + `main` / `hardening` + `gate-fast` + `lost-writer`) Report

## Overview

Branch `joined-hard` starts from frozen `joined` (`7b658f7`, code at `79a2531`), merges `main` (`adf6d99` = `hardening 7f0e2a5` + `CHANGELOG.md` + `docs/DESIGN.md`), fixes the two `remember_snapshot` / packed-history seams with test-first commits (`e655c34`, `326006b`), merges `main` (`782025c`, `gate-fast`), removes `used_up`/`wrote`/`trimmed` so `infer()` matches `main` (`f531791`), moves loud `LOST` logging and counting for unreadable heads into `mend()` (`ed3ecc2`, `8a74121`), and merges `main` (`f6b2c9e`, unknown-writer `closed_at_from` fix) as its own merge commit (`d5a3f17`).

First-parent commit stack on `joined-hard` (above frozen `joined` `7b658f7`):

1. `6066358` — `Merge main (adf6d99) into joined-hard`
2. `e655c34` — `Seam 1: unpack reverse delta before remember_snapshot inserts behind head`
3. `326006b` — `Seam 2: disable by_pid and unindex stamps when remember_snapshot inserts out-of-order id`
4. `a8f8157` — `Merge main (782025c, gate-fast) into joined-hard`
5. `89bc960` — `Write joined-hard REPORT.md with gate-fast overlaps, verification, 25m endure, and steady-state census`
6. `f531791` — `Remove used_up, wrote, and trimmed from infer to match main`
7. `ed3ecc2` — `Log LOST loudly and count if merge() ever sees an unreadable head`
8. `d5a3f17` — `Merge main (f6b2c9e, unknown-writer closed_at_from fix) into joined-hard`
9. `8a74121` — `Log LOST and count unreadable-head drop inside mend() for all callers`

All build profiles (`--release`, `--release --features checked`, `--release --features chaos`, and `cargo test --release --no-run`) compile with **0 warnings** and **0 new Cargo dependencies**.

---

## Merge Overlaps with `main`

### `a8f8157` (`main 782025c`, `gate-fast`)

| File & location | Conflict / overlap | Side kept |
|---|---|---|
| `src/daemon.rs:901–980` (`has_writer` / `writer_check`) | `joined-hard` had `rename_exchange_never_misses_open_perm_when_staging_is_watched` right above `has_writer`; `782025c` replaced `has_writer` with `WriterCheck` / `writer_check` / `has_writer` / `same_proc_sole_new_close` / `LEASE_FORK_LOCK` and unit tests. | **Kept both**: `joined-hard`'s staging `FAN_OPEN_PERM` test immediately above `782025c`'s `WriterCheck` / G2 code and tests verbatim. |
| `src/daemon.rs:2052` (`admit()`) & `src/daemon.rs:2716` (G2 call site) | `782025c` accessed `stamp.3` / `all[0].6.3` for its 4-tuple `Stamp` size; `joined-hard` uses the 3-tuple `Stamp = (ino, mtime_ns, size)`. | **Kept `782025c`'s `gate()` verbatim**, adapting only the 3-tuple `Stamp` size accesses (`.3 -> .2`). |
| `src/daemon.rs:7842–7866` (`run()` thread spawns) | `joined-hard` spawns `"unlink"` and names `"gate"`/`"names"`; `782025c` added `watches_ready: Arc<OnceLock<SystemTime>>`. | **Kept both**: `joined-hard`'s `"unlink"` and named threads, passing `782025c`'s `watches_ready` to `gate()` and setting it 20 ms after `watch_fd`. |
| `test/soak.sh:22–36` | `joined-hard` checked `back`; `782025c` added `check` / fail-on-`CHECK`. | **Kept both**. |

### `d5a3f17` (`main f6b2c9e`, unknown-writer `closed_at_from`)

| File & location | Conflict / overlap | Side kept |
|---|---|---|
| `src/daemon.rs:6773–6777` (`Ev::Moved` `closed_at_from`) | `f6b2c9e` changed `closed_at_from` to `temp_save \|\| !v.by.is_empty()`. | **Took `f6b2c9e`'s rule**, keeping `read_text(q, q.len() - 1, &mut None)?` and `Instant::from(v.begun/v.born)` for packed `Version` (`!q[0].found` has the same meaning as in `main`: `push` sets `found: matches!(why, Why::Found)` and `pack` never touches `found`). |
| `src/sim.rs:2836–2938` | Both branches appended tests at the end of `src/sim.rs`. | **Kept both** (`lead_same_change_twice`, `lead_fast_agents`, and `f6b2c9e`'s `save_by_an_unknown_writer_is_merged_when_its_place_was_taken`). |

---

## All 8 Seams from `main` (`adf6d99`) + Post-Review Fixes

1. **Seam 1 (`e655c34`, test-first):** `remember_snapshot` inserts behind `head`. If `q[len - 2]` was a reverse delta against `head`, inserting `snap` between them corrupted delta application (`sim::packed::remember_snapshot_on_packed_delta_preserves_every_version` panicked at `src/pack.rs:305:30: range end index 1393 out of range for slice of length 1183`). Fixed by unpacking `q[len - 2]` to `Text::Plain` before inserting `snap` and marking warm.
2. **Seam 2 (`326006b`, test-first):** `remember_snapshot` inserts a larger `id` before `head`, breaking `by_pid_newest()`'s monotonic-id assumption (`remember_snapshot_with_active_by_pid_preserves_infer_and_versions` failed with `by_pid_newest: (0, 0), the long way (0, 1)`). Fixed by calling `disable_by_pid(q, &mut self.stamp_ver)`.
3. **Seam 3 (`6066358`):** Adapted 3-tuple `Stamp` across `gate()`, `Core`, and `Ev::RawBackup`.
4. **Seam 4 (`6066358`):** `merge_guarded` flushes deferred puts, reads `head` via `read_text`, and uses `Core::put`.
5. **Seam 5 (`6066358` → `f531791`):** Removed `Version.used`, `USED`, `use_up`, `used_up`, `Hist.trimmed`, `jammed`, `wrote`, `Reads::for_each_pid`, and the `18887b6` `undone` filter so `infer()` picks candidates identically to `main`. Added `lead_same_change_twice` (**passes**) and `lead_fast_agents`, marked the 10 `18887b6`-only tests `#[ignore]` (known gap 7 on `main`, deferred to `old-reads`), and restored `test/busy.py` to `main`'s two loops.
6. **Seam 6 (`6066358` → `ed3ecc2`/`8a74121`):** `Core::note` flushes `self.log` on `CONFLICT | LOST | ignored-empty | PUT-FAILED | NOT-WATCHED | LEFTOVER`.
7. **Seam 7 (`6066358` → `a8f8157`):** `gate()` kept verbatim from `main` (only 3-tuple `Stamp` `.3 -> .2`).
8. **Seam 8 (`6066358` → `d5a3f17`):** `CHANGELOG.md` and `docs/DESIGN.md` keep `main`'s lost-edits text plus memory notes.

### Unreadable head in `mend()` (`ed3ecc2` + `8a74121`)

In normal operation, `mend(&p) == None` on a tracked file is **unreachable**: `pack_one` for `i + 1 == q.len()` only calls `pack_head` (`Raw::Mem` / `Raw::Lz4` / `Raw::Ram`, never `Raw::Disk`), so the current head never leaves RAM. It can only be reached on RAM/LZ4 corruption or a synthetic corrupt-head test where disk recovery in `mend()` also fails. When `head.is_none()` drops a history inside `mend()` (covering all four callers: `merge`, `Ev::Moved`, `homeless`, `bring`), `mend()` now logs `LOST` (flushed) to `.git/swarmd/log`, prints `swarmd: LOST unreadable head ...` to stderr, and increments `LOST_UNREADABLE_HEAD`. Verified both in-place (`merge() -> mend()`) and by-rename (`Ev::Moved -> mend()`) in `sim::packed::a_disk_that_fails_costs_no_edit_and_no_daemon`.

---

## 5,000-Seed Exact `infer()` Comparison Against `main` (`782025c`)

Ran the exact same 5,000 random schedules (`45,780` saves total) through both unmodified `main` (`782025c`) and `joined-hard` (`f531791`), comparing every save's chosen base text hash and final file text:

- **2,500 `mixed` seeds** (5 agents, 40 steps, in-place + rename + append + tools + unchanged saves): **0 / 2,500 diffs**.
- **1,500 `fast` seeds** (6 agents in one process, 100 steps, `same=20%`, `idle=20%`, `one spot` & `own spots`): **0 / 1,500 diffs**.
- **1,000 `change` seeds** (3 agents, 30 steps, replace/delete/move/from-memory): **994 / 1,000 identical**; **0 diffs in `infer()` candidate sets (`saw`/`from`)** across all 45,780 saves. The **6 seeds** that differ (`4200, 4236, 4804, 4953, 4973, 4996`) all occur when `from` is empty (`from=[]`, agent saving from memory after >2 s) and `main` has a duplicate `*base == *head && !on_disk` `put()` version that takes 2 of `ranked()`'s 3 `c[0..3]` slots.

### Worked example: seed `4953`, save #5

On save #2 (`who=[102]`, `*base == *head && !on_disk`), `main` pushes `id=4` (`by=[102]`) **and** duplicate `id=5` (`by=[]`, identical text); `joined-hard` pushes `id=4` once and attaches the new disk stamp to it. On save #5 (`who=[102]`, `saw=[(2, 3849 ms)]`, **`from=[]`** on both), `if from.is_empty()` fills `from` with all recently retired versions:

- **Incoming `new` text** (agent 102 moved `line 15 by 2` from top to line 6):
  `start 0 / start 1 / start 2 / start 3 / start 4 / start 5 / line 15 by 2 / line 1 by 1`
- **Current `head`** (`main` `id=9`, `joined-hard` `id=8`):
  `line 15 by 2 / start 0 / start 1 / start 3 / line 14 by 0 / start 5 / line 1 by 1`
- **Relevant candidates in `from`:**
  - `id=4` (and `main`'s duplicate `id=5`): `line 15 by 2 / start 0 / start 1 / start 2 / start 3 / start 4 / start 5 / line 1 by 1` → `apart = 0`, Myers `cost = 2`.
  - `main` `id=7` / `joined-hard` `id=6`: `line 15 by 2 / start 0 / start 1 / start 3 / start 4 / start 5 / line 1 by 1` → `apart = 1`, `cost = 3`.
  - `id=2`: `start 0 / start 1 / start 2 / start 3 / start 4 / start 5 / line 1 by 1` → `apart = 1`, **`cost = 1`**.
- **Top-3 `c[0..3]` in `ranked()` (ordered by `(apart, Reverse(idx))`, then min by `cost`):**
  - **`main`:** `c = [(0, id=5), (0, id=4), (1, id=7)]` — duplicate `(id=5, id=4)` occupies 2 of 3 slots, pushing `id=2` out of `c[0..3]`. Min `cost` picks **`id=5`** (`cost = 2`).
    - Resulting merged file: `start 0 / start 1 / start 3 / line 14 by 0 / start 5 / line 15 by 2 / line 1 by 1`.
  - **`joined-hard` (and `main` without its duplicate `id=5`):** `c = [(0, id=4), (1, id=6), (1, id=2)]` — `id=2` enters the 3rd slot and wins `cost = 1`, picking **`id=2`**.
    - Resulting merged file: `line 15 by 2 / start 0 / start 1 / start 3 / line 14 by 0 / start 5 / line 15 by 2 / line 1 by 1`.

In every one of the 6 seeds, `joined-hard` picks the exact version `main` itself ranks once its duplicate `put()` version is absent.

---

## Correctness Suite (`8a74121`, using `CHECK`-failing harnesses)

| Check | Filesystem | Binary | Result |
|---|---|---|---|
| Clean `touch src/*.rs src/sim/*.rs` + `cargo test --release --no-run` | btrfs | release | **0 warnings** across release, checked, chaos, and test builds |
| `RUNS=2000 cargo test --release` | btrfs | release | **202 unit/sim + 6 CLI passed, 0 failed** (18 ignored), including `lead_same_change_twice`, `save_by_an_unknown_writer_is_merged_when_its_place_was_taken`, `a_disk_that_fails_costs_no_edit_and_no_daemon` (in-place + rename) |
| `sim::check::pairs` (`--ignored`) | btrfs | release | **174,552 schedules passed, 0 failed** (`47.88 s`) |
| `test/busy.py` (10 rounds) | btrfs | `--features checked` | **PASS** (`0/11` self, `0/11` helper) |
| `test/g2_checks.py` | btrfs / ext4 | `--features checked` | **PASS** both (`checks=0 panics=0 missing_dup_halves=0 close_with_inside2=40`) |
| `test/stat_race.py` | btrfs / ext4 | `--features chaos` | **PASS** both (`r_saw_W=True W_cnt=1 R_cnt=1 conflicts=0`) |
| `test/empty_switch.py` | btrfs / ext4 | `--features checked` | **PASS** both (`640` edits, `20` btrfs / `10` ext4 switches, `LOST=0 dup=0 conflicts=0 panics=0 errors=0`) |
| `test/chaos.sh` seeds 1 & 2 (8 + 8 = 16 runs) | btrfs / ext4 | `--features chaos` | **8/8 PASS btrfs + 8/8 PASS ext4** (`163,840` edits, `0` lost/doubled/conflicts/failed/pending/real drops, **`check=0`**) |
| `test/pool.sh` 3 rounds × 6 suites (18 + 18 = 36 runs) | btrfs / ext4 | `--features checked` | **18/18 PASS btrfs + 18/18 PASS ext4** (`368,640` edits, `0` lost, `0` doubled, `0` emptied, `0` rescued, `0` conflicts, `0` panics, **`check=0`**) |
| `endure 10000 40000 2 15` (2 rounds) | btrfs | release | **2/2 PASS** (`76,724` & `76,745` edits, **`0` lost, `0` doubled, `0` missing, `check=0`**, `172 MB` RSS / `180 MB` HWM, `23 s` CPU) |
| Earlier `326006b` checks (unchanged code) | btrfs / ext4 | release / checked | `answered.py` **14/14**, `stall_repro.py` **8/8**, `stuck.py` **4/4**, `leftover.py` **PASS**, `soak.sh` **15/15**, `chaos.sh` seeds 1–3 + `CHAOS_DROP=3` **16/16**, `--features checked` `table.sh` + `endure 1000 4000 1 2` **0 CHECK differs** |

*(In `sim::bench::bench` with `UNCHECKED=1`, `8a74121` runs at `24.5 µs/save` (`22.2–22.3 µs` on head, `46.6–46.8 µs` stale, `6.6–6.7 s` wall) vs `18.8 µs/save` on `326006b` because matching `main`'s candidate set without `used_up` keeps multiple reads inside the 2 s window on head saves.)*

---

## 25-Minute Steady State (`endure 10000 40000 25 15`, whole-cgroup v2)

Measured sequentially under an exclusive lock on a quiet 16-core btrfs host pinned to 8 cores (`AllowedCPUs=0-7`, `MemoryMax=5G`). Nothing else ran beside any run (1-minute load `0.63–2.09`, purely from `endure`).

| Metric | `joined` (`79a2531`) | `joined-hard` pre-`f531791` (`326006b`) | **`joined-hard` final (`d5a3f17`: +`gate-fast`, +`f6b2c9e`, −`used_up`)** | Delta (`d5a3f17` vs `79a2531`) |
|---|---|---|---|---|
| Idle (40,000 files adopted) | `63.2 M` RSS / `63.9 M` cg | `63.4 M` RSS / `63.6 M` cg | **`61.8 M` RSS / `62.2 M` cg** | `-1.4 M` / `-1.7 M` |
| Steady RSS (min 13–25) | `433.2–435.8 M` | `461.5–464.8 M` | **`418.9–426.3 M`** | **`-9.5 to -14.3 M`** |
| **Peak RSS (VmHWM)** | `471.3 M` | `501.3 M` | **`455.4 M`** | **`-15.9 M`** |
| **End RSS** | `435.3 M` | `462.3 M` | **`425.4 M`** | **`-9.9 M`** |
| Steady cgroup (min 13–25) | `459.9–463.4 M` | `489.8–493.4 M` | **`447.2–455.5 M`** | **`-7.9 to -12.7 M`** |
| **Peak cgroup (`memory.peak`)** | `499.4 M` | `531.3 M` | **`485.1 M`** | **`-14.3 M`** |
| **End cgroup (`memory.current`)** | `441.6 M` | `468.4 M` | **`431.1 M`** | **`-10.5 M`** |
| Spill file / disk reads | `0.0 M` (`0`) | `0.0 M` (`0`) | **`0.0 M` (`0`)** | `0` |
| `stamp_ver` / `by_pid` | `0 KB` / `0 KB` | `0 KB` / `0 KB` | **`0 KB` / `0 KB`** | `0` |
| **Total CPU** | `193.47 s` | `216.23 s` | **`207.82 s`** | `+14.35 s` |
| — `gate` thread | `115.80 s` | `138.81 s` | **`131.08 s`** | `+15.28 s` (`-7.73 s` from `gate-fast`) |
| — `merge` thread (`Core`) | `60.68 s` | `60.53 s` | **`59.78 s`** | `-0.90 s` |
| — `old` thread | `9.35 s` | `9.23 s` | **`9.36 s`** | `+0.01 s` |
| — `names` thread | `7.61 s` | `7.63 s` | **`7.55 s`** | `-0.06 s` |
| Edits / Lost / Doubled / Wrong | `996,155` / `0` / `0` / `0` (`2 s`) | `996,319` / `0` / `0` / `0` (`3 s`) | **`996,300` / `0` / `0` / `0` (`3 s`, `check=0`)** | `0` lost, `0` doubled |

Removing `Version.used` (`32 B` per `Version` + `used_many` heap + glibc arena churn) recovered **`-36.9 MB` end RSS** and **`-46.2 MB` peak cgroup** relative to `326006b`, more than paying for hardening's `+26.7 MB` of `gate()` maps and bringing `joined-hard` **below frozen `joined` (`79a2531`)** on both RSS and whole-cgroup memory.

---

## Where the Steady-State Memory Goes (Census by Kind, No Fix Applied)

Measured with a throwaway instrumented build (`326006b` + `SWARM_CENSUS=1`, not committed) on `endure 10000 40000 16 15` at `t=900 s` (steady state, `RSS = 461.42 MB`, `smaps Anonymous = 457.65 MB`, `mallinfo2`: `uordblks = 220.63 MB`, `hblkhd = 123.70 MB`, `live_malloc = 344.34 MB`, `fordblks = 119.14 MB`):

| Category | Steady (`t=900 s`) | % of RSS | Exact counts / details |
|---|---:|---:|---|
| **1. glibc free arena chunks (`mallinfo2.fordblks`)** | **`119.14 MB`** | **25.8%** | Unreturned brk heap fragmentation (`arena = 339.78 M`, `uordblks = 220.63 M`, `fordblks = 119.14 M`) |
| **2. `Version` structs (`VecDeque<Version>`) + `Few::Many`** | **`101.22 MB`** | **21.9%** | `439,952` versions (`cap = 487,289`) × `208 B` = `96.66 MB` (`87.27 M` live + `9.39 M` slack) + `stamps_many` (`2.28 M`) + `used_many` (`2.28 M`). *(In `d5a3f17`, dropping `Version.used` shrinks `Version` `208 -> 176 B`, saving `-14.9 M` structs + `-2.3 M` `used_many` + `~20 M` `fordblks` = `-37 M` RSS.)* |
| **3. `Core::reads` hash table + `Reads::Small` heap** | **`76.90 MB`** | **16.7%** | `413,822` entries (`cap = 916,125`) → `73.00 MB` SwissTable (`One=362,951`, `Small=50,871` with `102,033` `Read`s = `3.90 MB` heap, `Big=0`) |
| **4. All file texts (40,000 heads + 399,951 deltas)** | **`46.85 MB`** | **10.2%** | `WholeLz4` (`32,498` cold heads): `24.57 M`; `WholeMem` (`7,502` hot heads): `19.09 M` + `0.52 M` ovh; `DeltaRam` (`399,951` retired): **`2.67 MB`** (`~7.0 B`/ver); `Disk`: `0.00 M` |
| **5. `Core::old` hash table** | **`41.00 MB`** | **8.9%** | `449,866` entries (`cap = 913,820`) → `41.00 MB` SwissTable |
| **6. `gate` thread maps** | **`29.63 MB`** | **6.4%** | `peer_writes.by_proc` `16.50 M` + `peer_writes.procs` `4.12 M` + `owed_writes.sent` `5.56 M` + `last_ev` `0.53 M` (= **`26.71 MB`**, the exact `+27 MB` delta of `326006b` over `79a2531`) + `lines` `1.85 M` + `bufs` `1.06 M` |
| **7. Other `Core` maps & `Hist`** | **`29.65 MB`** | **6.4%** | `done` `9.21 M`, `Hist` `6.55 M` (`by_pid = 0.00 M`), `files` `6.14 M`, `lines` `4.56 M`, `born` `3.12 M`, `warm`/`loose`/`awaited`/`displaced` `0.04 M`, `stamp_ver = 0.00 M` |
| **8. Allocator chunk headers + stacks + watches** | **`~19.09 MB`** | **4.1%** | `live_malloc (344.34 M) - instrumented (325.25 M)` |
| **Total (`live_malloc + fordblks`)** | **`463.48 MB`** | **100.4%** | Matches `RSS = 461.42 MB`; cgroup adds `~8 MB` kernel/slab + `~20 MB` active page cache (`0.0 M` at end) |

The `+36 MB` step at minute 12–13 in all builds happens because `reads` (`402k -> 414k`) and `old` (`441k -> 450k`) edge past `~458k` right after `KEEP = 600 s`, triggering simultaneous SwissTable doublings (`36.5 -> 73.0 MB` and `20.5 -> 41.0 MB`, `hblkhd` `66.7 -> 123.7 MB`).
