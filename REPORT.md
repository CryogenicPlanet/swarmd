# `perf-next` Performance Report — Merge Thread (`Core`)

Branch `perf-next` stacked on the merge of `tools-live` (`b06ea15`) and `lines` (`f17fed8`), base commit `7010599`.

| Commit | Change |
|---|---|
| `bc393c9` | Baseline `Core` profile split on `7010599` before any code changes |
| `67aae91` | Order `Core::infer` `ranked()` candidates by `(count_diff, Reverse(i))` with early `break`; empty-side fast path in `lines::apart_by_text`; fast ranking-only 64-bit `line_hash` in `lines::lines` |
| `753003e` | Create staging files with `old.st_mode & 0o777` and skip `fchown`/`fchmod` in `Core::put` and `Core::homeless` when owner/mode already match |
| `59ce964` | `FastMap` (`BuildHasherDefault<FastHash>`) for `Core`'s kernel-keyed maps (`reads`, `done`, `old`, `born`, `displaced`, `loose`, `awaited`) |
| `1f8f669` | Cherry-pick `6f1e629` from `scale2` (`lines::splice_merge`, `layout::neutral_lines`, `unhide` `Cow`) |
| `ad61deb` | Fix `neutral_lines` trailing-backslash edge case via `layout::neutral_splice(merged, splice_at, old_mid, new_mid)` and add 50,000-case random equivalence tests |
| `ceac027` | Eliminate `symlink_metadata(p)` `i_rwsem` blocking in `Pins::take` via single stack-buffered `fd_link`; mark `take`/`take_unlinked` `#[must_use]` and keep all `File` closes outside `self.held.lock()` |

All timed runs compare old and new in alternating rounds on the same 12-CPU Linux workstation under `~/heavy.lock` using the same `7010599` load driver for both daemons, CPU from `/proc/<pid>/task/<tid>/sched` (`se.sum_exec_runtime`), memory from `VmRSS`/`VmHWM`.

---

## 0. Baseline Profile of `Core` (`7010599`, `tools-live` + `lines`) Before Changes

Uninstrumented baseline (`GAP_MS=0 PAUSE_MS=0 hammer 64 160 200 mixed`, 10,240 saves, load `6.60 → 6.60`):
- `edits=10240`, `rate=13,969/s`, `behind=783ms`, `Core=132.56 µs/save` (`user=1,020 ms`, `sys=320 ms` → **76.1% user / 23.9% kernel**), `gate=65.49 µs/save`, `tot=211.94 µs/save`, `LOST=0`, `dup=0`.

### User + Kernel Phase Split (`prof2-ml`, vDSO `Instant::now()` timers, ~20 ns/probe)

Run on the same 12-CPU workstation (`load=6.60 → 11.52`, `edits=10,240`, `Core=142.03 µs/save` = `1,454.41 ms`, `user=1,050 ms`, `sys=400 ms`; `8,596` calls to `three`/`put`, avg `q.len()=44.7`, avg `from.len()=22.1`, avg `body.len()=5,133 B`):

| Bucket | Calls | Total (ms) | µs/call | µs/save | % of Core |
|---|---:|---:|---:|---:|---:|
| `ev_closed` (includes `save`/`merge`/`three`/`put`) | 10,243 | 1,460.48 | 142.58 | 142.62 | ~100%* |
| `ev_moved` (`moved_held_take` = 49.91 ms / 4.87 µs/save) | 13,718 | 62.34 | 4.54 | 6.09 | 4.3% |
| `ev_opened` | 15,531 | 11.25 | 0.72 | 1.10 | 0.8% |
| `sweep` + `stats_pub` | 2 | 1.42 | 707.1 | 0.14 | 0.1% |
| **`merge_infer` (total)** | **10,242** | **499.41** | **48.76** | **48.77** | **34.3%** |
| ↳ `infer_ranked_apart` | 3,364 | **340.62** | **101.25** | **33.26** | **23.4%** |
| ↳ `infer_seen` | 10,242 | 69.11 | 6.75 | 6.75 | 4.8% |
| ↳ `infer_exact` | 9,794 | 29.91 | 3.05 | 2.92 | 2.1% |
| ↳ `infer_settled` | 3,423 | 28.65 | 8.37 | 2.80 | 2.0% |
| ↳ `infer_pick` | 10,242 | 19.19 | 1.87 | 1.87 | 1.3% |
| ↳ `infer_undone` | 10,242 | 4.10 | 0.40 | 0.40 | 0.3% |
| ↳ `infer_ranked_cost` | 3,364 | 1.49 | 0.44 | 0.15 | 0.1% |
| **`merge_three` (total)** | **8,596** | **433.11** | **50.38** | **42.30** | **29.8%** |
| ↳ `three_add_line` | 8,596 | **262.79** | **30.57** | **25.66** | **18.1%** |
| ↳ `three_balanced` | 8,596 | **121.30** | **14.11** | **11.85** | **8.3%** |
| ↳ `note_total` (`note_write` = 20.99 ms) | 12,857 | 40.44 | 3.15 | 3.95 | 2.8% |
| **`put_total`** (`8,596` puts) | **8,596** | **416.66** | **48.47** | **40.69** | **28.6%** |
| ↳ `put_parent_of` + `put_drop_dir` | 8,596 | 82.50 | 9.60 | 8.06 | 5.7% |
| ↳ `put_openat_new` | 8,596 | 66.18 | 7.70 | 6.46 | 4.6% |
| ↳ `put_rename_exch` | 8,596 | 56.93 | 6.62 | 5.56 | 3.9% |
| ↳ `put_rename_norep` | 8,596 | 46.16 | 5.37 | 4.51 | 3.2% |
| ↳ `put_write_new` | 8,596 | 37.66 | 4.38 | 3.68 | 2.6% |
| ↳ `put_shard_mark` | 8,596 | 31.05 | 3.61 | 3.03 | 2.1% |
| ↳ `put_fchown` + `put_fchmod` | 8,596 | 30.71 | 3.57 | 3.00 | 2.1% |
| ↳ `put_push_book` | 8,596 | 16.53 | 1.92 | 1.61 | 1.1% |
| ↳ `put_fstatat_old` + `put_fstatat_disp` + `put_tmp_meta` | 8,596 | 29.14 | 3.39 | 2.84 | 2.0% |
| ↳ `put_close_tmp` + `put_held_disp` | 8,596 | 14.75 | 1.72 | 1.44 | 1.0% |
| `merge_push` + `merge_stamp` | 10,242 | 27.10 | 2.65 | 2.65 | 1.9% |

*\*Wall-clock timers slightly exceed thread CPU due to kernel/mutex waits in `put_parent_of`, `put_rename_exch`, and `moved_held_take`.*

### Ideas Explicitly Kept Out (Safety Over Speed)

- **Cached directory FDs (`put_parent_of`, 6.83 µs/save)**: dropped. If a folder is renamed or replaced before `Core` processes the inotify event, putting into a cached FD would silently write into a folder no longer in the tree; verifying the path on every put negates the savings.
- **Reusing `merge()`'s `statx` in `put()` (`put_fstatat_old`, 1.06 µs/save)**: dropped. The fresh `fstatat_nofollow` right before staging checks the live inode/mode/owner/regular-file status right before the swap.
- **Removing the second `renameat2` (`put_rename_norep`, 4.51 µs/save)**: kept. Exchanging directly with unwatched `.git/swarmd/new` would move any concurrent unmarked file out of watched directories and reopen the `FAN_OPEN_PERM` race on displaced files.

---

## 1. Audit & Profile of `scale2`'s `6f1e629` on `7010599`

Before touching `Core::three`, we tested and profiled `6f1e629` (`lines::splice_merge` + `layout::neutral_lines`) directly on `7010599`:

- **Profile (`GAP_MS=0 PAUSE_MS=0 hammer 64 160 200 mixed`, load `2.11 → 12.48`)**:
  - `base-ml`: `behind=686ms`, `Core=123.83 µs/save`, `tot=199.42 µs/save`
  - `6f1e629`: `behind=453ms`, `Core=95.68 µs/save`, `tot=171.94 µs/save`
  - `merge_three` fell from `42.30 µs/save` to **`6.98 µs/save`**: `splice_merge` hit **4,526 / 4,751 (95.3%)** at `2.84 µs/save`, leaving only `0.85 µs/save` in `add_line` and `0.36 µs/save` in `balanced`.
  - After `6f1e629`, `merge_infer` became 45.1% of `Core` (`37.01 µs/save`), led by `infer_ranked_apart` (`21.53 µs/save`, 26.2%).
- **Random-input equivalence audit**:
  - `splice_merge` vs full `line_merge` (`diffy` + `unhide`): **50,000 random inputs, 14,938 hits, 0 mismatches**.
  - `neutral_lines` across `.rs`, `.js`, `.ts`, `.py`, `.go`, `.c`, `.json` (50,000 random contexts including JS regex literals, template strings, quotes, comments, and backslashes): **2 mismatches** (`a.c`, `a.js`), both when the line immediately preceding the splice ended with `\\\n` — an unclosed `'` or `"` on that line jumps across `\n` into the spliced neutral lines in `token_end`, changing `balanced()` from `Some(true)` to `Some(false)`. No mismatches from JS regex literals, template strings, or Python.
  - Fixed in `ad61deb` by returning `splice_at` from `splice_merge` and rejecting `merged[splice_at - 2] == b'\\'` in `layout::neutral_splice` (0 mismatches across 50,000 random cases).

---

## 2. Step-by-Step Alternating Results (3 Rounds Each)

### Step 1 (`67aae91`): `ranked()` count-ordered early break + `apart_by_text` empty-side + fast ranking-only `line_hash`

Verified all callers of `lines::lines()` (`Version::lines`, `ranked()`, `followed-rename` similarity, `rejoined` fork ranking, and tests): ranking/similarity only, never line-drop decisions (documented in `lines::lines()`).

`base-ml` (`7010599`) vs `67aae91` (`GAP_MS=0 PAUSE_MS=0 hammer 64 160 200 mixed`, 10,240 saves/run, 0 LOST / 0 dup):

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS (MB) | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1 | `base-ml` | 14,902 | 768 | 129.49 | 63.08 | 206.16 | 149.1 | 29.00→29.00 |
| 1 | `67aae91` | 14,784 | 502 | 103.72 | 61.92 | 177.96 | 126.7 | 29.00→26.68 |
| 2 | `67aae91` | 14,606 | 452 | 99.19 | 63.78 | 174.60 | 121.4 | 26.68→26.68 |
| 2 | `base-ml` | 14,795 | 748 | 128.17 | 62.58 | 203.77 | 148.7 | 26.68→24.62 |
| 3 | `base-ml` | 14,418 | 772 | 132.60 | 64.10 | 210.40 | 150.2 | 24.62→24.62 |
| 3 | `67aae91` | 14,594 | 675 | 123.93 | 64.18 | 203.24 | 136.5 | 24.62→22.89 |
| **Mean** | **`base-ml` → `67aae91`** | **14,705 → 14,661** | **763 → 543 (-28.8%)** | **130.09 → 108.95 (-16.2%)** | **63.25 → 63.29** | **206.78 → 185.27 (-10.4%)** | **149.3 → 128.2 (-14.1%)** | |

### Step 2 (`753003e`): Skip redundant `fchmod` / `fchown` when already matching

`67aae91` vs `753003e` (same workload, 0 LOST / 0 dup; R1 ran under higher background load `15.2 → 19.8`):

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS (MB) | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1 | `67aae91` | 11,318 | 1,384 | 197.24 | 83.79 | 305.76 | 154.6 | 15.19→15.19 |
| 1 | `753003e` | 7,668 | 894 | 188.81 | 122.47 | 337.66 | 145.9 | 15.19→19.82 |
| 2 | `753003e` | 11,990 | 522 | 113.57 | 75.90 | 202.98 | 122.8 | 19.82→19.82 |
| 2 | `67aae91` | 13,954 | 747 | 130.75 | 67.05 | 213.66 | 140.4 | 18.63→18.63 |
| 3 | `67aae91` | 14,314 | 712 | 126.14 | 64.36 | 204.81 | 138.6 | 18.63→17.22 |
| 3 | `753003e` | 14,703 | 596 | 113.01 | 64.02 | 191.32 | 124.8 | 17.22→17.22 |
| **Mean** | **`67aae91` → `753003e`** | **13,195 → 11,454** | **948 → 671 (-29.2%)** | **151.38 → 138.46 (-8.5%)** | **71.73 → 87.46** | **241.41 → 243.99** | **144.5 → 131.2** | |

### Step 3 (`59ce964`): `FastMap` for `Core`'s kernel-keyed maps

`753003e` vs `59ce964` (same workload, quiet load `5.38 → 4.55`, 0 LOST / 0 dup):

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS (MB) | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1 | `753003e` | 14,711 | 509 | 103.50 | 63.08 | 179.14 | 126.0 | 5.38→5.38 |
| 1 | `59ce964` | 14,880 | 371 | 89.01 | 62.09 | 162.27 | 115.9 | 5.38→5.11 |
| 2 | `59ce964` | 14,693 | 510 | 103.35 | 62.34 | 178.41 | 128.6 | 5.11→5.11 |
| 2 | `753003e` | 14,452 | 483 | 100.85 | 62.31 | 175.35 | 124.0 | 5.11→4.78 |
| 3 | `753003e` | 14,802 | 698 | 122.55 | 63.23 | 201.15 | 134.8 | 4.78→4.78 |
| 3 | `59ce964` | 14,655 | 345 | 88.65 | 63.95 | 163.58 | 115.4 | 4.78→4.55 |
| **Mean** | **`753003e` → `59ce964`** | **14,655 → 14,743** | **563 → 409 (-27.4%)** | **108.97 → 93.67 (-14.0%)** | **62.87 → 62.79** | **185.21 → 168.09 (-9.2%)** | **128.3 → 120.0** | |

### Step 4 (`ceac027`): `Ev::Moved` / `Pins::take` CPU vs Wall Profile & Fix

CPU (`CLOCK_THREAD_CPUTIME_ID`) vs wall (`CLOCK_MONOTONIC`) breakdown of `Ev::Moved` on `ad61deb` (`hammer 64×160 hot=200 mixed`, `load=4.80`):

| Bucket | Calls | CPU (ms) | CPU/call | Wall (ms) | Wall/call | Blocked Wait (ms) |
|---|---:|---:|---:|---:|---:|---:|
| `ev_moved_total` | 10,645 | 111.65 | 10.49 µs | 162.85 | 15.30 µs | 51.20 |
| `take_lock_wait` (`self.held.lock()`) | 5,122 | 4.01 | 0.78 µs | 4.17 | 0.81 µs | **0.16** |
| **`take_stat` (`fs::symlink_metadata(p)`)** | **5,123** | **18.76** | **3.66 µs** | **66.31** | **12.94 µs** | **47.55 (92.9% of wait)** |
| `take_readlink` (`/proc/self/fd/<fd>`) | 5,122 | 25.39 | 4.96 µs | 26.22 | 5.12 µs | 0.83 |
| `take_pop` | 5,123 | 8.04 | 1.57 µs | 9.28 | 1.81 µs | 1.24 |
| `moved_drop_file` (`close(fd)`) | 12 | 0.03 | 2.25 µs | 0.03 | 2.25 µs | **0.00** |
| `moved_awaited` (`5,110` pins stored in `awaited`) | 5,110 | 4.69 | 0.92 µs | 4.86 | 0.95 µs | 0.17 |

- Neither mutex contention (`0.16 ms`) nor `close()` (`0.03 ms`) was the cause: **92.9% of wait time (`47.55 ms`) was `Pins::take` calling `fs::symlink_metadata(p)` on temp paths under `self.held.lock()`, blocking on `src/`'s `i_rwsem`** against concurrent writers.
- `ceac027` replaces `symlink_metadata(p)` + heap-allocating `fs::read_link` with a single lockless stack-buffered `readlink("/proc/self/fd/<fd>")` (`fd_link`, falling back to `symlink_metadata` only if `readlink` fails or returns a path outside `root`), marks `Pins::take` / `take_unlinked` `#[must_use]`, and binds the returned pin in `set_aside` so no `File` is closed under `self.held.lock()`.

`ad61deb` vs `ceac027`, 3 alternating rounds on `rename` (`64×160 hot=200`, 10,240 saves/run, 0 LOST / 0 dup):

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | Load |
|---|---|---:|---:|---:|---:|---:|---|
| 1 | `ad61deb` | 11,166 | 9 | 47.95 | 82.12 | 143.71 | 16.23→14.93 |
| 1 | `ceac027` | 11,679 | 8 | 50.19 | 82.60 | 147.37 | 14.93→14.93 |
| 2 | `ceac027` | 11,682 | 9 | 51.67 | 84.64 | 150.61 | 14.93→14.93 |
| 2 | `ad61deb` | 10,499 | 10 | 53.63 | 88.62 | 156.08 | 14.93→19.18 |
| 3 | `ad61deb` | 10,442 | 9 | 55.48 | 89.52 | 159.09 | 19.18→19.18 |
| 3 | `ceac027` | 11,516 | 10 | 52.98 | 85.59 | 152.81 | 19.18→23.09 |
| **Mean** | **`ad61deb` → `ceac027`** | **10,702 → 11,626 (+8.6%, 3/3)** | **9.3 → 9.0** | **52.35 → 51.61** | **86.75 → 84.28 (-2.5 µs)** | **152.96 → 150.26** | |

*(On `mixed` 3 rounds under a transient load jump `12.96 → 17.29`, both builds ran ~46–48 µs outside the spike and ~71–79 µs during it; `rename` shows the clean +8.6% agent throughput gain from removing `i_rwsem` contention on `src/`.)*

---

## 3. Whole Branch vs Base (`7010599`) Across All 6 Workload Shapes (6 Alternating Rounds Each)

All runs on the 12-CPU Linux workstation under `~/heavy.lock`, `GAP_MS=0 PAUSE_MS=0`, `0 LOST / 0 dup` in every run.

### Overview Across All 6 Shapes (Mean; Median in Parentheses Where Host Load Spiked)

| Workload Shape | `7010599` Core (µs/save) | `perf-next` Core (µs/save) | Core Delta | `7010599` → `perf-next` Behind | `7010599` → `perf-next` Total CPU | Why / Where Ceiling Remains |
|---|---:|---:|---:|---:|---:|---|
| **Mixed 4 KB** (`64×160 hot=200`) | 137.42 | **41.94** | **-69.5% (3.28×)** | 835 → **8.7 ms (-99%)** | 215.79 → **113.96 (-47.2%)** | `gate` (63.8 µs) is now 1.5× Core |
| **`inplace` only 4 KB** (`64×160 hot=200`) | 194.83 (176.8) | **48.62 (38.0)** | **-75.0% (4.0×)** | 1,457 → **97 ms** (med 1,339 → **12.5 ms**) | 266.02 → **105.88 (-60.2%)** | Biggest win; no `Pins::take` / temp renames |
| **`TOOLS=1`** (`32×150 hot=10 mixed`) | 275.07 (270.9) | 283.02 **(248.6)** | **-8.2% med** (+2.9% mean*) | 662 → 639 ms (med 669 → **600 ms**) | 446.13 → 471.47 (med 430 → **407**) | **Smallest gain**: `Core.born` already skipped `ranked()`; `put()` I/O + per-PID `Opened`/`Moved` dominate |
| **1 hot file, 200 agents** (`200×20 hot=1`) | 1,509.8 (1,430) | 1,397.2 **(1,032)** | **-27.8% med** (-27.4% clean R1–4) | 5,661 → 5,163 ms (med 5,365 → **3,773 ms**) | 1,668 → 1,580 (clean 1,539 → **1,154**) | Still ~1 ms/save: `q.len()` ~2,000, ~5 writers/func miss `splice_merge`, 1 full `put()` per save |
| **200 KB files** (`32×40 hot=20 mixed`) | 1,715.9 (1,622) | **1,263.8 (1,262)** | **-26.3% (6/6)** | 1,906 → **1,327 ms (-30.4%)** | 1,978.4 → **1,517.8 (-23.3%)** | O(file_size) `write_all` + `String` copy + `shared`/`count` dominate |
| **1.5 MB files** (`16×15 hot=10 mixed`) | 6,207.4 (6,183) | **4,859.2 (4,822)** | **-21.7% (6/6)** | 1,173 → **843 ms (-28.1%)** | 7,582.5 → **6,221.7 (-17.9%)** | Same O(file_size) copy/I/O + `gate` synchronous 1.5 MB `slurp` (1.33 ms/save) |

*\*`TOOLS=1` R2 and `hot=1` R5–R6 saw transient host load spikes; all 6 rounds are listed below.*

### Shape 0: Mixed 4 KB (`64×160 hot=200 mixed`, `7010599` vs `ad61deb`, 10,240 saves/run)

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS (MB) | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1 | `7010599` | 13,686 | 926 | 146.62 | 67.58 | 231.14 | 152.4 | 4.13→9.41 |
| 1 | `ad61deb` | 15,580 | 9 | 41.48 | 62.59 | 112.21 | 82.3 | 9.41→9.41 |
| 2 | `ad61deb` | 15,346 | 9 | 41.98 | 64.14 | 114.36 | 82.2 | 9.41→14.10 |
| 2 | `7010599` | 14,491 | 904 | 143.08 | 62.45 | 220.90 | 153.0 | 14.10→14.10 |
| 3 | `7010599` | 14,630 | 820 | 134.76 | 62.69 | 211.14 | 151.9 | 14.10→18.41 |
| 3 | `ad61deb` | 15,100 | 9 | 42.06 | 63.96 | 114.25 | 82.2 | 18.41→18.41 |
| 4 | `ad61deb` | 15,138 | 8 | 41.91 | 64.52 | 114.63 | 82.2 | 18.41→16.94 |
| 4 | `7010599` | 14,617 | 790 | 134.07 | 63.19 | 211.06 | 151.5 | 16.94→16.94 |
| 5 | `7010599` | 15,062 | 784 | 131.98 | 62.79 | 208.72 | 148.9 | 16.94→15.82 |
| 5 | `ad61deb` | 15,130 | 8 | 42.53 | 64.67 | 115.43 | 82.4 | 15.82→15.82 |
| 6 | `ad61deb` | 15,363 | 9 | 41.70 | 63.11 | 112.89 | 82.0 | 15.82→14.56 |
| 6 | `7010599` | 14,542 | 784 | 134.03 | 64.16 | 211.79 | 150.5 | 14.56→14.56 |

### Shape 1: `inplace` Only (`64×160 hot=200 inplace`, `7010599` vs `ceac027`, 10,240 saves/run)

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS (MB) | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1 | `7010599` | 18,007 | 1,362 | 178.38 | 52.72 | 241.46 | 152.4 | 12.02→12.02 |
| 1 | `ceac027` | 18,403 | 15 | 39.35 | 52.96 | 94.45 | 82.3 | 12.02→11.14 |
| 2 | `ceac027` | 19,561 | 10 | 36.55 | 50.58 | 89.01 | 81.0 | 11.14→11.14 |
| 2 | `7010599` | 17,719 | 1,306 | 173.13 | 53.24 | 236.37 | 150.6 | 11.14→11.14 |
| 3 | `7010599` | 18,580 | 1,316 | 173.20 | 51.58 | 235.12 | 152.7 | 10.65→10.65 |
| 3 | `ceac027` | 17,424 | 117 | 52.24 | 54.74 | 110.67 | 92.3 | 10.65→10.44 |
| 4 | `ceac027` | 14,567 | 422 | 93.18 | 66.21 | 167.53 | 114.3 | 10.44→10.44 |
| 4 | `7010599` | 12,903 | 1,964 | 258.98 | 75.27 | 350.60 | 153.9 | 10.44→10.40 |
| 5 | `7010599` | 16,869 | 1,267 | 175.30 | 56.14 | 241.74 | 150.5 | 10.40→10.40 |
| 5 | `ceac027` | 20,021 | 10 | 35.66 | 49.14 | 86.59 | 80.4 | 9.81→9.81 |
| 6 | `ceac027` | 19,547 | 10 | 34.72 | 50.63 | 87.02 | 79.4 | 9.81→9.81 |
| 6 | `7010599` | 14,173 | 1,526 | 209.96 | 68.47 | 290.81 | 151.0 | 9.81→9.10 |

### Shape 2: `TOOLS=1` (`32×150 hot=10 mixed`, `7010599` vs `ceac027`, 4,800 child-process saves/run)

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS (MB) | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1 | `7010599` | 6,091 | 684 | 267.39 | 137.19 | 427.87 | 90.3 | 9.10→9.10 |
| 1 | `ceac027` | 6,102 | 592 | 251.18 | 137.39 | 412.18 | 92.2 | 9.10→11.18 |
| 2 | `ceac027` | 2,862 | 969 | 459.18 | 287.17 | 794.90 | 92.4 | 11.18→10.68 |
| 2 | `7010599` | 4,903 | 570 | 279.25 | 149.82 | 454.35 | 90.2 | 10.68→10.68 |
| 3 | `7010599` | 5,995 | 720 | 272.74 | 135.51 | 431.68 | 90.0 | 10.68→13.59 |
| 3 | `ceac027` | 6,232 | 622 | 248.92 | 134.02 | 405.58 | 91.5 | 13.59→13.59 |
| 4 | `ceac027` | 6,204 | 607 | 247.43 | 135.75 | 406.71 | 91.8 | 13.59→16.35 |
| 4 | `7010599` | 6,054 | 680 | 269.14 | 134.62 | 427.44 | 90.5 | 16.35→15.28 |
| 5 | `7010599` | 4,461 | 658 | 306.86 | 186.46 | 523.32 | 90.5 | 15.28→15.28 |
| 5 | `ceac027` | 6,182 | 566 | 243.09 | 135.41 | 401.84 | 92.5 | 15.28→14.13 |
| 6 | `ceac027` | 5,414 | 479 | 248.30 | 135.91 | 407.60 | 92.1 | 14.13→14.13 |
| 6 | `7010599` | 6,259 | 658 | 255.04 | 134.01 | 412.10 | 90.1 | 14.13→13.00 |

### Shape 3: One Hot File, 200 Agents (`200×20 hot=1 mixed`, `7010599` vs `ceac027`, 4,000 saves/run)

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS (MB) | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1 | `7010599` | 8,180 | 4,921 | 1,318.48 | 120.34 | 1,458.08 | 348.2 | 9.84→9.29 |
| 1 | `ceac027` | 7,681 | 3,649 | 1,005.23 | 123.13 | 1,147.40 | 348.2 | 9.29→8.63 |
| 2 | `ceac027` | 7,705 | 3,767 | 1,030.81 | 124.24 | 1,173.56 | 341.1 | 8.63→8.18 |
| 2 | `7010599` | 8,236 | 5,299 | 1,409.11 | 119.33 | 1,547.63 | 346.3 | 8.18→7.22 |
| 3 | `7010599` | 7,736 | 5,298 | 1,415.17 | 127.34 | 1,561.42 | 341.8 | 7.22→6.88 |
| 3 | `ceac027` | 8,472 | 3,628 | 988.46 | 114.04 | 1,121.43 | 346.8 | 6.88→6.57 |
| 4 | `ceac027` | 8,000 | 3,778 | 1,033.33 | 121.42 | 1,174.25 | 346.1 | 6.57→6.28 |
| 4 | `7010599` | 7,678 | 5,431 | 1,445.11 | 124.10 | 1,589.83 | 346.2 | 6.28→5.61 |
| 5 | `7010599` | 7,029 | 7,102 | 1,864.05 | 148.89 | 2,037.67 | 351.3 | 5.61→5.72 |
| 5 | `ceac027` | 5,425 | 8,802 | 2,319.07 | 211.79 | 2,569.01 | 351.5 | 5.72→19.59 |
| 6 | `ceac027` | 4,361 | 7,353 | 2,005.98 | 247.74 | 2,293.89 | 347.9 | 19.59→18.67 |
| 6 | `7010599` | 5,246 | 5,915 | 1,607.04 | 181.92 | 1,815.72 | 348.0 | 17.65→16.64 |

### Shape 4: 200 KB Files (`32×40 hot=20 mixed`, `f0=200,326 B`, `7010599` vs `ceac027`, 1,280 saves/run)

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS (MB) | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1 | `7010599` | 3,978 | 1,801 | 1,630.29 | 233.81 | 1,884.11 | 520.1 | 11.44→11.44 |
| 1 | `ceac027` | 4,057 | 1,308 | 1,241.27 | 230.56 | 1,491.22 | 522.4 | 11.44→10.68 |
| 2 | `ceac027` | 3,973 | 1,235 | 1,196.19 | 231.63 | 1,447.14 | 522.1 | 10.68→9.99 |
| 2 | `7010599` | 4,004 | 1,877 | 1,691.81 | 233.37 | 1,944.19 | 519.4 | 9.99→9.99 |
| 3 | `7010599` | 3,759 | 1,745 | 1,597.49 | 249.25 | 1,865.59 | 519.8 | 9.99→9.43 |
| 3 | `ceac027` | 3,945 | 1,342 | 1,282.26 | 236.10 | 1,537.33 | 523.6 | 9.43→8.83 |
| 4 | `ceac027` | 3,948 | 1,250 | 1,200.70 | 230.48 | 1,450.36 | 524.0 | 8.83→8.83 |
| 4 | `7010599` | 4,045 | 1,719 | 1,566.97 | 230.74 | 1,817.34 | 519.3 | 8.83→8.60 |
| 5 | `7010599` | 4,004 | 1,792 | 1,614.59 | 232.03 | 1,865.49 | 517.4 | 8.60→7.99 |
| 5 | `ceac027` | 3,961 | 1,363 | 1,293.94 | 232.85 | 1,546.68 | 523.4 | 7.99→7.99 |
| 6 | `ceac027` | 3,897 | 1,464 | 1,368.21 | 243.19 | 1,634.07 | 523.1 | 7.99→7.67 |
| 6 | `7010599` | 3,559 | 2,499 | 2,194.01 | 274.58 | 2,493.65 | 520.2 | 7.67→7.54 |

### Shape 5: 1.5 MB Files (`16×15 hot=10 mixed`, `f0=1,535,075 B`, `7010599` vs `ceac027`, 240 saves/run)

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS (MB) | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|
| 1 | `7010599` | 634 | 1,254 | 6,678.58 | 1,488.91 | 8,197.48 | 770.1 | 40.25→37.35 |
| 1 | `ceac027` | 648 | 844 | 5,024.20 | 1,389.87 | 6,444.88 | 776.3 | 37.35→37.35 |
| 2 | `ceac027` | 719 | 794 | 4,599.69 | 1,310.94 | 5,940.83 | 774.0 | 37.35→34.36 |
| 2 | `7010599` | 716 | 1,203 | 6,301.76 | 1,306.36 | 7,639.85 | 773.5 | 34.36→34.36 |
| 3 | `7010599` | 699 | 1,177 | 6,205.88 | 1,345.84 | 7,583.75 | 771.8 | 34.36→31.69 |
| 3 | `ceac027` | 716 | 838 | 4,826.47 | 1,329.32 | 6,186.27 | 770.4 | 31.69→31.69 |
| 4 | `ceac027` | 709 | 906 | 5,080.78 | 1,323.49 | 6,435.26 | 779.8 | 29.23→29.23 |
| 4 | `7010599` | 737 | 1,160 | 6,139.48 | 1,315.80 | 7,485.78 | 775.7 | 29.23→26.89 |
| 5 | `7010599` | 716 | 1,166 | 6,159.62 | 1,309.49 | 7,499.81 | 769.4 | 26.89→26.89 |
| 5 | `ceac027` | 715 | 842 | 4,807.21 | 1,318.07 | 6,155.94 | 776.3 | 26.89→24.82 |
| 6 | `ceac027` | 693 | 836 | 4,817.00 | 1,320.32 | 6,167.26 | 780.3 | 24.82→24.82 |
| 6 | `7010599` | 729 | 1,079 | 5,758.81 | 1,298.79 | 7,088.26 | 755.6 | 22.91→22.91 |

---

## 4. Full Verification Suite

- `ad61deb`: `RUNS=2000 cargo test --release` (146 + 6 CLI passed), `pairs` passed, `git.sh` (8/8), `editors.sh` (26/26), `table.sh` (480 rows, 0 lost/doubled), `soak.sh` (all 15 styles, 5,312 edits, 0 lost/kept-aside/duplicated/back), `copied.py`, `busy.py`, `held.py` (+ `child`), `noted.py`, `order.py` (20/20), `kill.sh` (0/20 stuck).
- `ceac027`: `cargo test --release` (147 + 6 CLI passed, including `pins_take_distinguishes_live_unlinked_and_renamed`), plus 0 LOST / 0 dup across all 30 runs of Shapes 1–5 and all 6 runs of `rename`/`mixed` A/B.

---

## 5. Functions Touched (for `scale3` Merge)

- **`src/lines.rs`**: `line_hash`, `lines`, `apart_by_text`, `find_unique_line_block`, `sync_changed`, `line_sig`, `contains_line`, `any_line_in`, `splice_merge` (plus random equivalence tests).
- **`src/layout.rs`**: `neutral_lines`, `neutral_splice` (plus random multi-language equivalence test).
- **`src/daemon.rs`**: `fd_link`, `Pins::{inside, take, take_unlinked}` (`#[must_use]`), `unhide` (`Cow`), `match_owner_mode`, `Reads::for_each_pid`, `FastHash` / `FastMap`, `retire` / `point` / `forget` / `settle`, `Core` kernel-keyed map fields, `Core::new`, `Core::infer` (`ranked()` + `used_up`), `Core::homeless`, `Core::three`, `Core::put`, `Core::handle` (`Ev::Moved` `take` callers). **`gate()` is untouched.**

---

## 6. Next Ceiling: `gate()` Optimization Roadmap (Preparation Only — No Code Until `answered` Lands)

Now that `Core` is down to `41.9 µs/save` on mixed 4 KB saves, **`gate` (`63.8 µs/save` on 4 KB; `234 µs/save` on 200 KB; `1,332 µs/save` on 1.5 MB) is the new ceiling**. From `gate-cost` (`c6e5a0c`) and our `gate` `perf` / `strace -c` profiles, here is what could go, in **order of size**, with the exact rules each idea touches:

1. **Offload `FAN_CLOSE_WRITE` file reads (`slurp`), UTF-8/`Bytes` allocation (`mprotect`), and close-path `fd_path` `readlink` to a batched `closer` thread** (`gate-cost` `7594a01` + `ce3ac30`, ready to rebase onto `answered`):
   - **Estimated size**: **-12 to -21 µs/save** on 4 KB (`-10%` to `-16.5%`), **-59 µs/save** on 64 KB (`-27.4%`), and **~1,000+ µs/save** on 1.5 MB files (removes `pread64` -97%, `mprotect` -92%, `readlink` -1.0/save from `gate`).
   - **Rules touched**: `FAN_CLOSE_WRITE` handling (only offloads when `!perm && !inside.contains_key(&ino)`) and `answer()` release order (must call `closer.wait(ino)` before `allow(f)` on any pending inode so a subsequent `open(O_TRUNC)` cannot mutate the file before `closer` finishes `pread64`). Does **not** touch `at_rest()`, `parked`, `retiring`, or admission rules.

2. **Reduce `FAN_OPEN_PERM` volume & kernel `poll` / `fanotify_write` / `fanotify_read` round-trips** (largest remaining kernel floor: ~`35–40%` of `gate`, ~`20–25 µs/save` on 4 KB):
   - **Estimated size**: up to **-15 to -20 µs/save** on uncontended reads/opens (Linux `fanotify_write` takes one response per `write(2)`, so saving `fanotify_write` requires fewer `FAN_OPEN_PERM` events reaching `gate`).
   - **Rules touched**: **Directly touches admission and fanotify mark rules** (`FAN_OPEN_PERM` vs `FAN_OPEN`, `FAN_MARK_IGNORED_MASK`, `inside`/`parked`/`retiring`, `admit()`). Must wait for `answered` (and coordinate with `perf-opus`).

3. **Avoid `call(tid)` (`/proc/<tid>/syscall`) in `admit()` when duplicate opens cannot happen** (~`11.7%` of `gate` on 8-core VM, ~`6–10 µs/save` on main group / post-rotation):
   - **Estimated size**: **-6 to -10 µs/save** whenever `doubled || f.0 == main` is true (`admit()` calls `call(tid)` on every open on `main`, and on all groups for 200 ms after rotation).
   - **Rules touched**: **Directly touches duplicate-open detection (`Inside.6` / `twice`)** during group rotation and sharding. Must wait for `answered` and be verified against rotation/sharding races.

4. **Skip or offload open-path `Mounts::name` (`readlink`) when `fresh` (`ctime <= 2 s`)** (~`9.5%` of `gate`, ~`6–8 µs/save`):
   - **Estimated size**: **-6 to -8 µs/save** under burst load (`answer()` calls `mounts.borrow().name(&f.1)` whenever `now - m.ctime() <= 2 s`, which hits ~100% of opens on hot files; `m.len() == 0` temp creation also calls `Mounts::name`).
   - **Rules touched**: **Touches `Ev::Opened.path` and `Core`'s `loose` filing race** (`Ev::Opened` arriving before `Ev::Moved` for a just-renamed temp file). Can only be skipped when no unfiled `loose` entry can match (or offloaded to `closer` while preserving FIFO ordering ahead of `Ev::Closed`).

5. **Eliminate duplicate `statx`, `try_clone`, and `mount_of` syscalls** (`gate-cost` `63c57b1` + open-path `admit`/`answer` `statx`):
   - **Estimated size**: **-4 to -6 µs/save** (`statx` -4.5/save from `Mounts::name` skipping `mount_of` when `known.is_empty()` and `slurp_into` reusing `m`, plus `fcntl` -1.0/save and `close` -1.1/save from moving `f` into `Ev::Closed.pin` when `!perm`; reusing `m` across `admit()`/`answer()` could save another 1–2 `statx`/save).
   - **Rules touched**:
     - `Mounts::name` short-circuit and `f` move: touches no admission rules.
     - `slurp_into` reusing `m`: must refresh `m` after `left(&all)` and after inline `>256 KiB` `answer()` (caught by `disk.sh`).
     - Reusing `m` in `answer()`: **directly touches the admission version-stamp rule** (`answer()` intentionally re-stats at admission time, not ask time). Only safe for unparked opens with no intervening event on `ino` in the same batch.

6. **Low-risk `FastMap` on `gate`'s integer/inode maps** (`inside`, `kept`, `mixed`, `taken`, `lines`, `heard`) + single `lines` lookup:
   - **Estimated size**: **-1 to -2 µs/save**; touches no admission/close rules.

### Known Null Results Not to Repeat in `gate()` (from `gate-cost`)
- Raw `libc` `/proc` reads in `line_of`/`left()`: < 1 µs saved (kernel `proc_pid_status` dominates).
- Offloading `FAN_CLOSE_NOWRITE` `close(fd)` to `closer`: zero net win (extra queue wakeup offsets ~1–2 µs `close`).
