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

`67aae91` vs `753003e` (same workload, 0 LOST / 0 dup; note R1 ran under higher background load `15.2 → 19.8`):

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

---

## 3. Whole Branch (`ad61deb`) vs Base (`7010599`), 6 Alternating Rounds

Measured on the 12-CPU Linux workstation under `~/heavy.lock` (`GAP_MS=0 PAUSE_MS=0 hammer 64 160 200 mixed`, 10,240 saves/run, 0 LOST / 0 dup in all 12 runs):

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS / HWM (MB) | LOST / dup | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|---|
| 1 | `7010599` | 13,686 | 926 | 146.62 | 67.58 | 231.14 | 152.4 | 0 / 0 | 4.13→9.41 |
| 1 | `ad61deb` | 15,580 | 9 | 41.48 | 62.59 | 112.21 | 82.3 | 0 / 0 | 9.41→9.41 |
| 2 | `ad61deb` | 15,346 | 9 | 41.98 | 64.14 | 114.36 | 82.2 | 0 / 0 | 9.41→14.10 |
| 2 | `7010599` | 14,491 | 904 | 143.08 | 62.45 | 220.90 | 153.0 | 0 / 0 | 14.10→14.10 |
| 3 | `7010599` | 14,630 | 820 | 134.76 | 62.69 | 211.14 | 151.9 | 0 / 0 | 14.10→18.41 |
| 3 | `ad61deb` | 15,100 | 9 | 42.06 | 63.96 | 114.25 | 82.2 | 0 / 0 | 18.41→18.41 |
| 4 | `ad61deb` | 15,138 | 8 | 41.91 | 64.52 | 114.63 | 82.2 | 0 / 0 | 18.41→16.94 |
| 4 | `7010599` | 14,617 | 790 | 134.07 | 63.19 | 211.06 | 151.5 | 0 / 0 | 16.94→16.94 |
| 5 | `7010599` | 15,062 | 784 | 131.98 | 62.79 | 208.72 | 148.9 | 0 / 0 | 16.94→15.82 |
| 5 | `ad61deb` | 15,130 | 8 | 42.53 | 64.67 | 115.43 | 82.4 | 0 / 0 | 15.82→15.82 |
| 6 | `ad61deb` | 15,363 | 9 | 41.70 | 63.11 | 112.89 | 82.0 | 0 / 0 | 15.82→14.56 |
| 6 | `7010599` | 14,542 | 784 | 134.03 | 64.16 | 211.79 | 150.5 | 0 / 0 | 14.56→14.56 |
| **Mean** | **`7010599`** | **14,505** | **835** | **137.42** | **63.81** | **215.79** | **151.4** | **0 / 0** | |
| **Mean** | **`ad61deb`** | **15,276 (+5.3%)** | **8.7 (-99.0%, 96×)** | **41.94 (-69.5%, 3.28×)** | **63.83 (0.0%)** | **113.96 (-47.2%, 1.89×)** | **82.2 (-45.7%)** | **0 / 0** | |

- Effective merge drain throughput (`edits / (wall + behind)`): `~6,645 → ~15,088 merges/s` (**2.27×**).
- `Core` (`41.9 µs/save`) is no longer the bottleneck — `gate` (`63.8 µs/save`) is now 1.5× larger.

### Post-Optimization `Core` Profile (`ad61deb`)

`s4-prof` on the same workload (`load=1.31 → 1.28`, `Core=43.65 µs/save`, `user=260 ms`, `sys=180 ms` = 40.9% sys, `behind=9 ms`):

| Bucket | Calls | Total (ms) | µs/call | µs/save | Before (`7010599`) µs/save |
|---|---:|---:|---:|---:|---:|
| `merge_infer` (total) | 10,242 | 145.31 | 14.19 | **14.19** | 48.77 (-70.9%) |
| ↳ `infer_ranked` | 207 | 15.09 | 72.90 | **1.47** | 33.26 (-95.6%) |
| `ev_moved` (mostly `HeldState::take`) | 7,478 | 132.71 | 17.75 | **12.96** | 6.09* |
| `put_total` | 2,356 | 104.09 | 44.18 | **10.16** | 40.69 (-75.0%) |
| `merge_three` (total) | 2,356 | 27.97 | 11.87 | **2.73** | 42.30 (-93.5%) |
| ↳ `three_splice_hit` (97.8% hit rate) | 2,303 | 9.18 | 3.99 | **0.90** | — |
| ↳ `three_fallback` | 53 | 3.99 | 75.28 | **0.39** | 37.51 |
| `merge_stamp` | 10,242 | 15.83 | 1.55 | **1.55** | 1.24 |
| `note_total` | 3,424 | 12.42 | 3.63 | **1.21** | 3.95 |
| `ev_opened` | 15,364 | 10.40 | 0.68 | **1.02** | 1.10 |

*\*`ev_moved` wall time grew slightly because `Core` drains immediately and hits `self.held` lock while `names` is actively pinning concurrent temp creations.*

---

## 4. Full Verification Suite (on `ad61deb`)

| Check | Result |
|---|---|
| `RUNS=2000 cargo test --release` | 146 passed, 0 failed + 6 CLI passed, 0 failed (17.8 s) |
| `pairs` (`cargo test --release -- --ignored pairs`) | passed (38.8 s) |
| `test/git.sh` | 8/8 ok |
| `test/editors.sh` | 26/26 ok |
| `test/table.sh` | `rows 480 LOST 0 doubled 0 conflicts 0 lines 482 of 482` |
| `test/soak.sh` (all 15 styles, 1 round, par=2, 5,312 edits) | 0 LOST, 0 kept-aside, 0 duplicated, 0 back across all 15/15 styles |
| `test/copied.py` | 2/2 ok (`41 ms`, `mine 1 times, other 1 times`) |
| `test/busy.py` | 3/3 ok (`0 of 11`, `0 of 11`, `0 of 10`) |
| `test/held.py` + `held.py child` | 2/2 ok (`[1, 1, 1]` both) |
| `test/noted.py` | ok |
| `test/order.py` | `20 files: right 20, conflict 0, wrong without a conflict 0` |
| `test/kill.sh` (20 tries, 32 agents) | `0 of 20 kills got stuck` |

---

## 5. Functions Touched (for `scale3` Merge)

- **`src/lines.rs`**: `line_hash`, `lines`, `apart_by_text`, `find_unique_line_block`, `sync_changed`, `line_sig`, `contains_line`, `any_line_in`, `splice_merge` (plus random equivalence tests).
- **`src/layout.rs`**: `neutral_lines`, `neutral_splice` (plus random multi-language equivalence test).
- **`src/daemon.rs`**: `unhide` (`Cow`), `match_owner_mode`, `Reads::for_each_pid` (from merge of `lines`), `FastHash` / `FastMap`, `retire` / `point` / `forget` / `settle` (signature `FastMap`), `Core` fields (`reads`, `done`, `displaced`, `awaited`, `loose`, `old`, `born`), `Core::new`, `Core::infer` (`ranked()` loop + `used_up`), `Core::homeless`, `Core::three`, `Core::put`. `gate()` admission and close logic is untouched.
