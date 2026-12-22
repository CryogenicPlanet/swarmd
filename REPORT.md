# `tools-live` Performance Report

Branch `tools-live` (`2f0e4a9..8286f28`) stacked on `gate2` (`2f0e4a9`):

| Commit | Change |
|---|---|
| `021e2f2` | Merge `560fbab` (`Core.born` shortcut so tool-per-save `infer` is independent of history length) |
| `055969b` | `endure`: `TOOLS=1` mode spawns a child process per save (50% in-place, 50% temp + rename) |
| `d872c07` | `Core.reads`: promote per-version reader list from linear `Vec` (`<= 32`) to indexed `BigReads` (`> 32`) |
| `e8ed819` | `parent_of`: avoid `fcntl(F_DUPFD_CLOEXEC)` + `close` on `root_fd` for subdirectory paths |
| `788ca71` | `Core::note`: format each log line into a single `String` and emit one `write_all` syscall |
| `8286f28` | Write new staging files in unwatched `.git/swarmd/new`, move into `.git/swarmd` via `renameat2(RENAME_NOREPLACE)`, then swap via `RENAME_EXCHANGE` |

All measurements below compare old and new in alternating rounds on the same machine under the benchmark lock, showing every round and load average. None of these commits touch `gate()`'s admission or close rules.

---

## 1. Live Tool-per-Save Verification & Benchmark (`021e2f2`, `055969b`)

Measured on an 8-core ext4 Linux VM under the benchmark lock (`TOOLS=1 swarmd endure <dir> 400 100 1 1`, 60 s run, ~23,900 child-process saves per run).

### Checked build (`--features checked`)

- `055969b`: `23,911` saves, `0 LOST`, `0 doubled`, `0 conflicts`, `0 late`, `0 of 1600 wrong`, `daemon 144 MB`, `load 10.21 -> 6.50`.
- `CHECKS`: `candidates 20067 (stopped early 0, at a young reader 20000), settled 0, undo 20615, bytes 31376`.
- `CHECK_FAILS = 0`: the `Core.born` shortcut fired 20,000 times against a live kernel with zero discrepancies against the full scan.

### Plain build: `gate2` (`2f0e4a9`) vs `tools-live` (`055969b`), 3 alternating rounds

| Round | Order | `gate2` Core (µs/save) | `055969b` Core (µs/save) | Delta | `gate2` saves / load | `055969b` saves / load | LOST / dup |
|---|---|---:|---:|---:|---|---|---|
| 1 | old → new | 269.48 | 214.63 | -20.4% | 23,940 (5.27→4.74) | 23,623 (4.74→3.62) | 0 / 0 |
| 2 | new → old | 380.65 | 214.90 | -43.5% | 23,890 (3.21→3.29) | 23,901 (3.03→3.21) | 0 / 0 |
| 3 | old → new | 366.28 | 217.35 | -40.7% | 23,903 (27.69→12.27) | 23,884 (12.27→7.05) | 0 / 0 |
| **Mean** | | **338.80** | **215.63** | **-36.4%** | | | |
| **Median** | | **366.28** | **214.90** | **-41.3%** | | | |

On short 1-second bursts where history has not grown long (`TOOLS=1 hammer` in Section 4), `Core.born` shows no CPU gain because per-PID `Opened` insertions offset the short-history scan savings.

---

## 2. Reader Index (`d872c07`)

`Core.reads` stays a compact `Vec<Read>` up to 32 readers (`Reads::Small`) and promotes above 32 (`Reads::Big`) to `by_line: HashMap<Line, u32>`, `by_pid: HashMap<i32, PidSlots>`, and `order: BTreeSet<(Instant, u32)>` for O(log N) eviction at the 4,096-reader cap.

### Microbenchmark (`many_readers_bench`, 20,000 opens, `UNCHECKED=1`)

Measured on the 8-core ext4 Linux VM under the benchmark lock (load `3.99`), 3 alternating rounds, `055969b` vs `d872c07`, µs per `Opened`:

| Case | `055969b` R1 / R2 / R3 | Mean | `d872c07` R1 / R2 / R3 | Mean | Speedup |
|---|---:|---:|---:|---:|---:|
| 1 reader | 0.07 / 0.09 / 0.09 | 0.08 | 0.06 / 0.10 / 0.07 | 0.08 | 1.0× (neutral) |
| 32 readers | 0.12 / 0.16 / 0.17 | 0.15 | 0.11 / 0.14 / 0.13 | 0.13 | 1.2× (neutral) |
| 33 readers | 0.12 / 0.11 / 0.11 | 0.11 | 0.13 / 0.13 / 0.13 | 0.13 | 0.9× (promotion boundary) |
| 1,000 readers | 1.63 / 1.61 / 1.63 | 1.62 | 0.19 / 0.17 / 0.16 | 0.17 | **9.4×** |
| 4,096 readers | 6.96 / 5.83 / 6.15 | 6.31 | 0.17 / 0.17 / 0.17 | 0.17 | **37.1×** |
| 4,096 + eviction | 16.95 / 16.78 / 17.63 | 17.12 | 0.55 / 0.55 / 0.55 | 0.55 | **31.1×** |

### Whole save path A/B under load (`hammer 64×160 hot=200 mixed`, 10,240 saves)

3 alternating rounds on the 8-core ext4 Linux VM (load `3.75 → 2.75`, `0 LOST / 0 dup`):
- `055969b`: `261.69 / 278.36 / 258.61 µs/save` (mean `266.22 µs/save`)
- `d872c07`: `281.50 / 273.18 / 262.30 µs/save` (mean `272.33 µs/save`)
- **No gain on low-reader workloads** (expected: single-process `hammer` stays in `Reads::Small`).

---

## 3. Staging Write Path (`e8ed819`, `788ca71`, `8286f28`)

### Why `.git/swarmd` keeps `FAN_OPEN_PERM`

Dropping `FAN_OPEN_PERM` from `.git/swarmd` directly opens a race: if an agent resolves `src/a.rs` just before `Core::put` runs `RENAME_EXCHANGE`, `fsnotify_perm` checks the displaced inode's new parent (`.git/swarmd`) and lets the open through unseen. Instead, `8286f28` keeps full `EVENTS` (`FAN_OPEN_PERM | FAN_CLOSE_NOWRITE | FAN_CLOSE_WRITE`) on `.git/swarmd`, writes new staging files into an unwatched sibling `.git/swarmd/new`, closes and shard-marks them there (`FAN_MARK_DONT_FOLLOW`), moves them into `.git/swarmd` via `renameat2(RENAME_NOREPLACE)`, and runs `RENAME_EXCHANGE` as before.

Verified with `daemon::rename_exchange_never_misses_open_perm_when_staging_is_watched` (privileged test): 4,000 racing opens across continuous `RENAME_EXCHANGE` swaps observe 0 missed `FAN_OPEN_PERM` events and 0 `FAN_OPEN_PERM` events from `write_staging` in `new/`.

### `write_staging` wait under load and extra rename cost when idle (`strace -T`)

3 alternating rounds of `788ca71` (before) vs `8286f28` (after) on the 8-core ext4 Linux VM under the benchmark lock:

#### Under load (`hammer 64×40 hot=50 mixed`, ~2,560 merges/run, load `87.29 → 62.81`)

| Round | `788ca71` `openat` mean (p50 / p95 / p99 / max) µs | `8286f28` `openat` in `new/` mean (p50 / p99 / max) µs | `8286f28` `RENAME_NOREPLACE` mean (p50 / p99 / max) µs | `8286f28` combined mean µs |
|---|---:|---:|---:|---:|
| 1 | 120.0 (66 / 125 / 1,570 / 10,203) | 22.9 (19 / 74 / 303) | 28.7 (24 / 82 / 250) | 51.6 |
| 2 | 132.8 (66 / 122 / 1,532 / 11,028) | 24.5 (19 / 104 / 825) | 30.7 (24 / 127 / 748) | 55.2 |
| 3 | 141.1 (63 / 112 / 1,832 / 17,502) | 27.7 (19 / 76 / 4,735) | 30.9 (25 / 93 / 289) | 58.6 |
| **Mean** | **131.3 µs** | **25.0 µs** | **30.1 µs** | **55.1 µs (-58.0%, 2.4×)** |

Tail latency drops ~10–15× (`p99` `1.53–1.83 ms` → `74–104 µs` + `82–127 µs`) because `Core` never queues behind the gate thread to create its staging file.

#### When quiet (`hammer 4×100 hot=2 mixed`, ~200 merges/run, load `62.81 → 49.06`)

| Round | `788ca71` `openat` mean (p50 / p99) µs | `8286f28` `openat` in `new/` mean µs | `8286f28` `RENAME_NOREPLACE` mean µs | `8286f28` combined mean µs |
|---|---:|---:|---:|---:|
| 1 | 138.8 (129 / 283) | 32.3 | 34.7 | 67.0 |
| 2 | 95.5 (89 / 219) | 34.0 | 34.1 | 68.1 |
| 3 | 104.7 (87 / 458) | 36.1 | 34.9 | 71.0 |
| **Mean** | **113.0 µs** | **34.1 µs** | **34.6 µs** | **68.7 µs (-39.2%, 1.6×)** |

Even when quiet, the extra local `renameat2(RENAME_NOREPLACE)` (~34.6 µs) is cheaper than waking the gate thread for `FAN_OPEN_PERM` (~79 µs overhead), saving `44.3 µs/merge` net.

### Syscall breakdown on `Core` (`strace -c`, `hammer 64×40 hot=50 mixed`, ~2,560 merges)

`d872c07` → `8286f28`:
- Total syscalls: `76,644 → 50,393` (`-26,251`, `-10.3` syscalls/merge)
- `openat`: `155.7 ms → 56.8 ms` (`-98.9 ms`)
- `write`: `29,426 → 5,705` calls (`126.8 ms → 53.6 ms`, from `788ca71` single-write `Core::note`)
- `fcntl`: `2,558 → 8` calls, `close`: `11,491 → 8,927` calls (from `e8ed819` `parent_of`)
- `renameat2`: `2,558 (72.7 ms) → 5,114 (108.9 ms)` (the extra `RENAME_NOREPLACE` in `8286f28`)

---

## 4. Whole Branch (`8286f28`) vs `gate2` (`2f0e4a9`), 6 Alternating Rounds

Measured on the 12-CPU Linux workstation under `~/heavy.lock` using the same `gate2` driver binary for both daemons, CPU from `/proc/<pid>/task/<tid>/sched` (`se.sum_exec_runtime`), memory from `VmRSS` / `VmHWM`.

### Workload A: Saturated mixed saves (`GAP_MS=0 PAUSE_MS=0 hammer 64 160 200 mixed`, 10,240 saves/run)

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS / HWM (MB) | LOST / dup | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|---|
| 1 | `gate2` | 14,481 | 1,515 | 146.47 | 86.57 | 249.72 | 150.3 | 0 / 0 | 8.61→7.92 |
| 1 | `8286f28` | 14,074 | 1,063 | 159.46 | 66.46 | 244.19 | 152.4 | 0 / 0 | 7.92→7.92 |
| 2 | `8286f28` | 14,490 | 875 | 142.26 | 64.71 | 224.70 | 150.7 | 0 / 0 | 7.92→7.85 |
| 2 | `gate2` | 13,436 | 1,885 | 176.97 | 103.81 | 305.47 | 150.0 | 0 / 0 | 7.85→7.62 |
| 3 | `gate2` | 11,864 | 1,418 | 140.39 | 97.83 | 254.87 | 150.3 | 0 / 0 | 7.62→7.62 |
| 3 | `8286f28` | 14,790 | 745 | 129.11 | 62.99 | 205.75 | 147.9 | 0 / 0 | 7.62→7.17 |
| 4 | `8286f28` | 14,493 | 836 | 139.73 | 63.62 | 217.27 | 152.0 | 0 / 0 | 7.17→7.17 |
| 4 | `gate2` | 14,532 | 1,432 | 138.26 | 84.05 | 239.32 | 150.6 | 0 / 0 | 7.17→11.88 |
| 5 | `gate2` | 14,406 | 1,454 | 141.79 | 82.49 | 240.77 | 150.7 | 0 / 0 | 11.88→11.17 |
| 5 | `8286f28` | 14,606 | 783 | 133.18 | 64.11 | 210.78 | 149.2 | 0 / 0 | 11.17→11.17 |
| 6 | `8286f28` | 14,597 | 731 | 128.72 | 63.50 | 205.40 | 147.4 | 0 / 0 | 11.17→10.35 |
| 6 | `gate2` | 14,367 | 1,471 | 142.27 | 82.77 | 241.60 | 150.9 | 0 / 0 | 10.35→9.52 |
| **Mean** | **`gate2`** | **13,848** | **1,529** | **147.69** | **89.59** | **255.29** | **150.5** | **0 / 0** | |
| **Mean** | **`8286f28`** | **14,508 (+4.8%)** | **839 (-45.1%)** | **138.74 (-6.1%)** | **64.23 (-28.3%)** | **218.02 (-14.6%)** | **149.9 (-0.4%)** | **0 / 0** | |

- `behind` drops in 6/6 rounds (`1,529 → 839 ms`, `-45.1%`); effective end-to-end drain throughput (`edits / (wall + behind)`) rises from `~4,510` to `~6,610 merges/s` (`+46.5%`).
- `gate` CPU drops in 6/6 rounds (`89.59 → 64.23 µs/save`, `-28.3%`) because writing in unwatched `new/` removes both `Core`'s `FAN_OPEN_PERM` and `FAN_CLOSE_WRITE` from the gate thread.
- Total daemon CPU drops in 6/6 rounds (`255.29 → 218.02 µs/save`, `-14.6%`). Memory is neutral (`150.5 → 149.9 MB`).

### Workload B: Short tool-per-save burst (`TOOLS=1 GAP_MS=0 PAUSE_MS=0 hammer 32 150 10 mixed`, 4,800 child-process saves/run)

| Round | Build | Rate (edits/s) | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | VmRSS / HWM (MB) | LOST / dup | Load |
|---|---|---:|---:|---:|---:|---:|---:|---|---|
| 1 | `gate2` | 7,472 | 761 | 178.69 | 130.91 | 327.53 | 82.4 | 0 / 0 | 4.12→4.03 |
| 1 | `8286f28` | 7,541 | 505 | 207.54 | 113.68 | 340.43 | 89.9 | 0 / 0 | 4.03→4.03 |
| 2 | `8286f28` | 7,670 | 490 | 205.42 | 114.51 | 339.70 | 89.7 | 0 / 0 | 4.03→4.03 |
| 2 | `gate2` | 7,410 | 755 | 176.02 | 132.54 | 326.00 | 82.3 | 0 / 0 | 4.03→7.55 |
| 3 | `gate2` | 7,536 | 776 | 181.79 | 130.75 | 330.40 | 82.2 | 0 / 0 | 7.55→7.03 |
| 3 | `8286f28` | 7,508 | 494 | 209.09 | 115.67 | 344.18 | 89.8 | 0 / 0 | 7.03→7.03 |
| 4 | `8286f28` | 7,035 | 482 | 212.11 | 116.39 | 347.80 | 90.8 | 0 / 0 | 7.03→7.03 |
| 4 | `gate2` | 7,592 | 848 | 198.22 | 130.29 | 350.65 | 82.2 | 0 / 0 | 7.03→6.54 |
| 5 | `gate2` | 7,590 | 839 | 193.90 | 130.36 | 345.34 | 82.3 | 0 / 0 | 6.54→6.26 |
| 5 | `8286f28` | 7,501 | 543 | 221.22 | 115.12 | 358.71 | 90.5 | 0 / 0 | 6.26→6.26 |
| 6 | `8286f28` | 7,372 | 463 | 209.82 | 114.10 | 343.51 | 90.9 | 0 / 0 | 6.26→5.84 |
| 6 | `gate2` | 7,596 | 754 | 179.46 | 130.50 | 327.26 | 82.2 | 0 / 0 | 5.84→5.84 |
| **Mean** | **`gate2`** | **7,533** | **789** | **184.68** | **130.89** | **334.53** | **82.3** | **0 / 0** | |
| **Mean** | **`8286f28`** | **7,438 (-1.3%)** | **496 (-37.1%)** | **210.87 (+14.2%)** | **114.91 (-12.2%)** | **345.72 (+3.3%)** | **90.3 (+9.7%)** | **0 / 0** | |

- `behind` drops in 6/6 rounds (`789 → 496 ms`, `-37.1%`) and `gate` CPU drops in 6/6 rounds (`130.89 → 114.91 µs/save`, `-12.2%`).
- `Core` CPU increases `+26.2 µs/save` (total `+11.2 µs/save`, `+3.3%`): previously `Core` slept waiting on `gate` (wall time, not charged to `Core` CPU), whereas `8286f28` runs the local `renameat2(RENAME_NOREPLACE)` on `Core` instead of sleeping.
- `VmRSS` increases `+8.0 MB` on this 10-file burst (`82.3 → 90.3 MB`): faster swaps expose the growing merged files earlier to subsequent writers, so intermediate snapshots retained in the 1-second history window carry more accumulated lines.

### Per-commit attribution & what showed no gain

Single-pass ablation on the 12-CPU workstation (`hammer 64×160 hot=200 mixed`, `GAP_MS=0 PAUSE_MS=0`, load `30.09 → 22.17`):

| Step | Commit | Behind (ms) | Core (µs/save) | Gate (µs/save) | Total CPU (µs/save) | Verdict |
|---|---|---:|---:|---:|---:|---|
| `gate2` | `2f0e4a9` | 1,911 | 183.69 | 107.38 | 312.94 | baseline |
| `tl-0` | `055969b` | 1,552 | 150.13 | 84.94 | 251.65 | `Core.born` helps long-history tool runs (-36% on 60 s `TOOLS=1 endure`); neutral on 1 s bursts |
| `tl-a` | `d872c07` | 1,529 | 146.30 | 83.50 | 246.99 | **No end-to-end gain** at <= 32 readers; 9.4×–37.1× at 1,000–4,096 readers |
| `tl-p` | `e8ed819` | 1,541 | 147.90 | 86.52 | 252.54 | **No measurable end-to-end gain** (saves 2 syscalls/merge, within noise) |
| `tl-n` | `788ca71` | 1,389 | 133.63 | 84.26 | 235.16 | Real `Core` CPU win (~10–14 µs/save, -80% `write` syscalls) |
| `tl-s` | `8286f28` | 862 | 142.03 | 63.27 | 219.58 | Biggest end-to-end win (-45% `behind`, -28% `gate` CPU, -15% total CPU) |

---

## 5. Crash Recovery & Full Verification Suite (on `8286f28`)

### Crash between write and rename + `kill.sh`

- `test/kill.sh` (20 tries, 32 agents): **`0 of 20 kills got stuck`**.
- Dedicated crash-between-write-and-rename test (SIGKILL mid-`hammer`, two partial `w*` files planted in `.git/swarmd/new`, restart daemon on the same directory, verify project files and run fresh `hammer`):
  - `before_restart new_files=2 (w1000000 w999999)`
  - `project_files_bad_before_restart=0`
  - `after_restart new_files=0` (`open_tree` unlinked both via `clean_new_dir(new_fd, None)`)
  - `project_files_bad_after_restart=0`
  - Post-restart `hammer 8×15 hot=8 mixed`: `edits=120 LOST=0 kept-aside=0 duplicated=0 markers=0 behind=8ms`, `after_post_restart_hammer new_files=0`.

### Test suite results (all on `8286f28`)

| Check | Result |
|---|---|
| `RUNS=2000 cargo test --release` | 125 passed, 0 failed + 6 CLI passed, 0 failed |
| `daemon::rename_exchange_never_misses_open_perm_when_staging_is_watched` | passed (4,000 racing opens, 0 missed) |
| `sim::planted_symlinks_and_files_in_staging_never_followed_or_overwritten` | passed (including `.git/swarmd/new` symlink check) |
| `pairs` (`cargo test --release pairs`) | 174,552 schedules passed |
| `test/git.sh` | 8/8 ok |
| `test/editors.sh` | 26/26 ok |
| `test/table.sh` | `rows 480 LOST 0 doubled 0 conflicts 0 lines 482 of 482` |
| `test/soak.sh` (12 styles, 1 round, par=2, 4,480 edits) | 0 LOST, 0 kept-aside, 0 duplicated across all 12/12 styles |
| `test/copied.py` | 2/2 ok (`41 ms`, `mine 1 times, other 1 times`) |
| `test/busy.py` | 2/2 ok (`0 of 11` both) |
| `test/held.py` + `held.py child` | 2/2 ok (`[1, 1, 1]` both) |
| `test/noted.py` | ok |
| `test/order.py` | `20/20 right, 0 conflict, 0 wrong` |

---

## 6. Rebase Surface

Files modified in `2f0e4a9..8286f28`:
- `src/daemon.rs`: `shard_mark`, `Tree` / `open_tree` / `clean_new_dir`, `parent_of`, `Reads` / `BigReads`, `Core::note`, `Core::put`, `Core::homeless`, `Core::sweep`, `Core::infer` (`Core.born`), and unit tests. `gate()` admission and close logic is untouched.
- `src/load.rs`, `src/main.rs`: `swarmd step` subcommand and `TOOLS=1` mode for `endure`.
- `src/sim.rs`, `src/sim/bench.rs`: `Core.born` shortcut tests, `.git/swarmd/new` symlink test, `many_readers_bench`.
