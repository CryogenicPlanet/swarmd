# Memory (`memory2`): report

Branch `memory2` on top of `memory` (`0ee15f2`) with `gate2` (`2f0e4a9`) merged (`aa583ff`), Risk 5 fixed (`853a5d6`), background LZ4 head caching + retired-head delta packing (`b622fb7`), and mid-pack concurrent-read / `SIGKILL` crash tests (`9ce1973`). Not pushed.

**Key numbers (`memory2` vs `gate2` `2f0e4a9`, whole-cgroup v2):**
- **Steady state (25 min, 10,000 agents, 40,000 files, ~1M edits, same machine):**
  - `gate2`: hits its memory budget cap at minute 5 and plateaus at **`1,219–1,233 MB` RSS** (peak `1,244.0 MB`) / **`1,262–1,282 MB` whole cgroup** (peak `1,289.6 MB`) by cutting its `KEEP` history window short.
  - `memory2`: **levels off flat at minute 14–25 at `374–382 MB` RSS** (peak `425.1 MB`) / **`419–426 MB` whole cgroup** (peak `467.8 MB`, `anon` `371–379 MB`) while keeping the full 10-minute `KEEP` window — **3.3× smaller RSS, 3.0× smaller whole cgroup**.
  - **Spill disk (`old-<pid>`) & file page cache:** **`0.0 MB` spill** and **`0.0–0.1 MB` file cache** for the entire 25 minutes (**`0` spill read-backs, `0` disk waits** across `996,385` edits).
- **2-minute bursts (10,000 agents, 40,000 files, 3 alternating rounds):**
  - **RSS:** `679.6–680.4 MB` → **`158.4–161.2 MB`** (peak `681.7–682.4 MB` → **`165.9–168.3 MB`**, **4.2× smaller**)
  - **Whole cgroup:** `694.1–697.2 MB` → **`173.0–176.5 MB`** (peak `722.1–726.4 MB` → **`206.1–210.2 MB`**, **4.0× smaller**)
  - **Spill disk & file cache:** **`0.0 MB`** (down from `267 MB` spill disk / `27,423` read-backs on `memory` `n1`).
- **Idle (`nobody editing`):**
  - **40,000 files:** `248.7 MB` RSS / `249.9 MB` cgroup → **`60.0–60.4 MB` RSS / `60.9–61.4 MB` cgroup** (`0.0 MB` spill; **4.1× smaller**)
  - **10,000 files:** `64.6 MB` RSS / `64.5 MB` cgroup → **`17.8 MB` RSS / `17.6 MB` cgroup** (`0.0 MB` spill; **3.7× smaller**)
- **`handle()` per save (`sim::bench::bench`, 100,000 saves, 3 alternating rounds):** `34.0–34.3 µs` → **`43.2–44.1 µs`** (`+9.6 µs`, sweeps `1.65–1.70 ms` → `1.73–1.78 ms`).
- **Edits lost across all runs & full correctness suite:** **0** (`996,385` steady-state edits, `231,278` 2-min endure edits, `174,552` `pairs` schedules, `RUNS=2000` 143/143, `soak` all 12 styles 0/4,480 lost, `table` 3/3 0 lost, `git`/`editors`/`copied`/`busy`/`held`/`noted`/`order` all pass).
- **`disk.sh`:** Deferred until `answered` lands on `main`, then rebase + 10 alternating rounds.

## What changed on `memory2`

| Commit | Change |
|---|---|
| `aa583ff` | Merge `gate2` (`2f0e4a9`) into `memory2`, keeping compact `At`, `Few<T>`, `pack::Text`, `Spill`, and all `gate2` fixes and `--features checked` checks |
| `853a5d6` | Fix Handover Risk 5: add zero-dependency `src/lz4.rs` (tested with random/edge/8 MB/damaged inputs), keep current file heads LZ4-compressed in RAM instead of spilling them to `old-<pid>`, add `Core::mend()` defense-in-depth disk recovery, and add regression test `sim::packed::spill_disk_loss_never_removes_peer_edits` |
| `b622fb7` | Keep actively saved current heads plain in `Raw::Mem(Arc<Head>)` up to `NEAR = 16 MB` / `SOON = 30 s` and LZ4-compress cooled heads on the existing `"old"` background thread (eliminating synchronous LZ4 on `handle()`), convert retired heads (`Raw::Mem`/`Raw::Lz4`/`Raw::Ram`) into reverse `Text::Delta`s when `chain < 32`, and remove the unused `Core.texts` map |
| `9ce1973` | Add deterministic mid-pack tests (`#[cfg(test)]`-only helpers): `sim::packed::concurrent_infer_and_undo_while_head_is_half_packed` and `sim::packed::crash_while_old_thread_holds_half_packed_head` |

### Risk 5 (spill disk losing a file's current text)

**The bug:** On `memory` (`0ee15f2`), quiet files' current versions (`q.back()`) were written to the unlinked spill file `old-<pid>` and dropped from RAM. If the spill disk later failed or returned corrupt bytes for a file's current text, `Core::mend()` popped the unreadable head (or forgot the file), leaving an older version (or nothing) as head. Because the user's file on disk had already been overwritten by the next writer (via `rename(tmp, p)` or `O_TRUNC` in place), `mend()` could not recover peer edits from disk, and a colliding save from an older version silently erased peers' edits. Even for an untouched adopted file (`v0`), losing `v0` before Peer B saved `v1` caused Peer A's colliding save from `v0` to pick `base = v1 == head` and overwrite Peer B's edit.

**Failing test first:** `sim::packed::spill_disk_loss_never_removes_peer_edits` (`src/sim/packed.rs`) tests:
1. Two peers edit a file, the history packs, every spilled slot on disk is corrupted (`Core::spoil_disk`), then a third agent saves from the original version (both by rename and in place). On `aa583ff` (before the fix), this failed immediately (`by_rename=true lost peer edit` — peers `200` and `300` vanished).
2. Untouched adopted file: A and B read `v0`, spill disk corrupts every spilled slot, B saves `v1`, then A saves from `v0`. Both edits must survive.
3. Defense-in-depth in `Core::mend()`: if a current slot ever becomes unreadable while the user's file on disk still holds that version (e.g. displaced write), `mend()` recovers it from disk by matching `stamp` or `(len, whole_sum)`.

**The fix:**
- **Current heads never go to the spill disk.** Adopted untouched files (`Why::Found`) are packed directly into `Raw::Lz4` / `Raw::Ram` in memory. Active saves (`!found`) wrap the current head in `Raw::Mem(Arc<Head>)` (zero-copy `Plain(Bytes)` while hot within `NEAR = 16 MB` and `SOON = 30 s`), and the `"old"` thread LZ4-compresses any live head once it cools or exceeds the hot budget. Retired heads (`Arc::strong_count == 1`) are dropped without compressing.
- **Retired heads become reverse deltas.** Previously, `pack_one()` returned early on any non-`Plain` version, leaving every retired head on quiet files as a full copy (which is why `memory` `n1` wrote `267 MB` to `old-<pid>` in 2 minutes). `memory2` converts retired `Raw::Mem`/`Raw::Lz4`/`Raw::Ram` heads into reverse `Text::Delta`s (~45–80 bytes in RAM) whenever `chain < 32`.
- **Spill disk is used only for rare large non-head deltas (`> 512 B`) or `CHAIN = 32` non-head anchors.** Even if the spill file fails completely, every file's current text stays intact in RAM so peers' edits are never removed.
- **Zero-dependency LZ4 (`src/lz4.rs`):** Checked with `lz4::tests::roundtrip_edge_cases_and_8mb` (empty, 1 byte, incompressible, long runs, exact block edges, 8 MB, non-UTF-8, 200 random inputs) and `lz4::tests::damaged_inputs_return_error_never_panic` (truncated, corrupted offsets/lengths, oversized claims, 500 fuzzed inputs).

### Mid-pack concurrent read and crash tests (`9ce1973`)

- **`sim::packed::concurrent_infer_and_undo_while_head_is_half_packed`:** Freezes a background packer thread inside `Head::pack` (via a `#[cfg(test)]` barrier after `lz4::pack` finishes and before swapping `HeadState::Plain → HeadState::Lz4`). At that exact frozen instant, runs:
  1. A colliding save from `v0` triggering `infer` + 3-way merge against the half-packed head `v1` → both edits survive.
  2. A second barrier freezing the new merged head `v2` mid-pack, then an undo save (`v0`) by a reader who saw `v2` → `infer`/`is` recognizes the undo cleanly with zero conflict.
  3. Releases both barriers, asserts both heads compress to `< len/2`, runs `Core::check()`, then runs an 80-step live race loop hammering `Head::pack` concurrently with saves and undos.
- **`sim::packed::crash_while_old_thread_holds_half_packed_head`:** Spawns a real child process with live `Core`, `.git/swarmd`, unlinked `old-<pid>` spill file, and merged edits, parks a packer thread mid-`Head::pack` on the current head, then terminates the child with `SIGKILL`. Verifies after crash:
  1. Project file on disk is completely intact with both merged edits.
  2. `.git/swarmd/` has zero leftover `old-*` spill files.
  3. A fresh `Core` started on the same directory adopts the file and cleanly merges two new colliding saves on top (all 4 edits intact).

## Measurements

### 1. Steady state: 25 minutes, 10,000 agents, 40,000 files, pause 15 (`endure 10000 40000 25 15`)

Measured on the 12-CPU / 30 GB test box under `heavy.lock` (one 25-minute hold per build, quiet machine), each daemon in its own systemd cgroup v2 (`MemoryAccounting=yes`, `MemoryMax=16G`, `SWARM_COUNT=1`), sampled every minute:

| Min | `gate2` RSS | `gate2` cgroup | `gate2` anon | `gate2` CPU | `memory2` RSS | `memory2` cgroup | `memory2` anon | `memory2` file / spill | `memory2` CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 | 250.1 MB | 251.7 MB | 247.1 MB | 1.0 s | 60.5 MB | 61.9 MB | 57.3 MB | 0.0 / 0.0 MB | 1.2 s |
| 1 | 446.6 MB | 475.5 MB | 443.6 MB | 10.1 s | 117.8 MB | 145.9 MB | 114.6 MB | 0.0 / 0.0 MB | 9.9 s |
| 2 | 660.0 MB | 694.6 MB | 656.9 MB | 19.0 s | 152.2 MB | 186.4 MB | 149.0 MB | 0.0 / 0.0 MB | 21.1 s |
| 3 | 878.6 MB | 914.6 MB | 875.5 MB | 27.9 s | 192.1 MB | 226.7 MB | 188.9 MB | 0.0 / 0.0 MB | 33.7 s |
| 4 | 1,131.9 MB | 1,169.0 MB | 1,128.8 MB | 36.9 s | 218.7 MB | 254.2 MB | 215.5 MB | 0.0 / 0.0 MB | 44.7 s |
| 5 | 1,203.0 MB | 1,241.5 MB | 1,199.9 MB | 46.5 s | 239.6 MB | 275.8 MB | 236.4 MB | 0.0 / 0.0 MB | 56.6 s |
| 6 | 1,204.2 MB | 1,242.9 MB | 1,201.2 MB | 56.1 s | 282.5 MB | 318.7 MB | 279.3 MB | 0.0 / 0.0 MB | 68.1 s |
| 7 | 1,204.8 MB | 1,244.3 MB | 1,201.7 MB | 65.6 s | 294.0 MB | 331.5 MB | 290.8 MB | 0.0 / 0.0 MB | 80.0 s |
| 8 | 1,204.9 MB | 1,244.9 MB | 1,201.8 MB | 75.3 s | 307.1 MB | 345.0 MB | 303.9 MB | 0.0 / 0.0 MB | 92.6 s |
| 9 | 1,204.9 MB | 1,245.5 MB | 1,201.8 MB | 84.9 s | 313.9 MB | 352.3 MB | 310.7 MB | 0.0 / 0.0 MB | 104.2 s |
| 10 | 1,204.9 MB | 1,246.4 MB | 1,201.8 MB | 94.6 s | 333.6 MB | 372.9 MB | 330.4 MB | 0.0 / 0.0 MB | 115.4 s |
| 11 | 1,205.2 MB | 1,247.3 MB | 1,202.1 MB | 104.3 s | 361.1 MB | 401.2 MB | 357.9 MB | 0.0 / 0.0 MB | 127.3 s |
| 12 | 1,219.5 MB | 1,262.2 MB | 1,216.5 MB | 114.0 s | 361.0 MB | 401.7 MB | 357.8 MB | 0.0 / 0.0 MB | 138.7 s |
| 13 | 1,219.5 MB | 1,263.1 MB | 1,216.5 MB | 123.7 s | 388.4 MB | 429.6 MB | 385.2 MB | 0.0 / 0.0 MB | 150.2 s |
| 14 | 1,219.6 MB | 1,263.2 MB | 1,216.5 MB | 133.3 s | 382.2 MB | 423.8 MB | 379.0 MB | 0.1 / 0.0 MB | 161.7 s |
| 15 | 1,219.8 MB | 1,264.2 MB | 1,216.7 MB | 142.9 s | 381.9 MB | 424.7 MB | 378.7 MB | 0.1 / 0.0 MB | 173.1 s |
| 16 | 1,219.8 MB | 1,264.8 MB | 1,216.7 MB | 152.6 s | 381.8 MB | 425.2 MB | 378.6 MB | 0.1 / 0.0 MB | 184.6 s |
| 17 | 1,232.2 MB | 1,278.5 MB | 1,229.1 MB | 164.3 s | 380.5 MB | 423.9 MB | 377.3 MB | 0.1 / 0.0 MB | 196.0 s |
| 18 | 1,232.2 MB | 1,278.2 MB | 1,229.1 MB | 174.1 s | 379.9 MB | 424.4 MB | 376.7 MB | 0.1 / 0.0 MB | 208.2 s |
| 19 | 1,232.2 MB | 1,279.0 MB | 1,229.1 MB | 184.2 s | 379.8 MB | 424.7 MB | 376.6 MB | 0.1 / 0.0 MB | 219.8 s |
| 20 | 1,232.2 MB | 1,279.0 MB | 1,229.2 MB | 193.9 s | 379.5 MB | 425.5 MB | 376.3 MB | 0.1 / 0.0 MB | 231.6 s |
| 21 | 1,232.2 MB | 1,281.0 MB | 1,229.2 MB | 203.7 s | 379.7 MB | 425.9 MB | 376.5 MB | 0.1 / 0.0 MB | 243.1 s |
| 22 | 1,232.6 MB | 1,281.5 MB | 1,229.5 MB | 213.4 s | 379.3 MB | 426.2 MB | 376.1 MB | 0.1 / 0.0 MB | 254.6 s |
| 23 | 1,232.6 MB | 1,281.9 MB | 1,229.5 MB | 223.1 s | 378.2 MB | 425.9 MB | 375.0 MB | 0.1 / 0.0 MB | 266.1 s |
| 24 | 1,232.7 MB | 1,282.4 MB | 1,229.6 MB | 232.9 s | 377.2 MB | 425.1 MB | 374.0 MB | 0.1 / 0.0 MB | 279.2 s |
| 25 | 1,233.1 MB | 1,281.3 MB | 1,230.0 MB | 243.7 s | 374.0 MB | 418.6 MB | 370.8 MB | 0.1 / 0.0 MB | 291.7 s |
| end | **1,233.1 MB** (HWM 1,244.0) | **1,260.5 MB** (peak 1,289.6) | 1,230.0 MB | 245.8 s | **374.0 MB** (HWM 425.1) | **400.3 MB** (peak 467.8) | 370.8 MB | **0.1 / 0.0 MB** | 293.4 s |

Summary of the 25-minute runs:
- **Does `memory2` level off, and where?** **Yes** — once `KEEP` (10 min) fills and `malloc_trim` settles around minute 13–14, `memory2` sits flat at **`374–382 MB` RSS / `419–426 MB` whole cgroup** (`anon` actually edges down from `385.2 MB` at min 13 to `370.8 MB` at min 25; peak `425.1 MB` RSS / `467.8 MB` cgroup). By contrast, `gate2` hits its 1 GB budget cap at minute 5 and has to shrink `self.keep` below 10 minutes to stay at `1,233 MB` RSS / `1,282 MB` cgroup.
- **Is spill still 0?** **Yes** — `spill_len = 0.0 MB`, `spill_disk = 0.0 MB`, `file = 0.0–0.1 MB`, and `SWARM_COUNT=1` reported `old texts read back 0, of those waited for the disk 0` over all 25 minutes.
- **Edits & correctness:** `gate2` `996,388` edits, `memory2` `996,385` edits — both **0 lost, 0 doubled, 0 conflicts, 0 late, 0 of 40,000 wrong (3 s settle)**.
- **25-minute per-thread CPU:**
  - `gate2`: `245.8 s` total (`159.0 s` gate, `76.8 s` merge, `10.0 s` names).
  - `memory2`: `293.4 s` total (`157.4 s` gate, `90.9 s` merge [+14.1 s / +0.56 s/min], `35.2 s` `"old"` thread, `10.0 s` names).

### 2. 2-minute alternating comparison (`endure 10000 40000 2 15`, 8-vCPU ext4 timing box)

Three alternating rounds (`R1: gate2 → memory2`, `R2: memory2 → gate2`, `R3: gate2 → memory2`), whole-cgroup v2:

| Round & build | Adopt | End RSS | Peak RSS (HWM) | End cgroup | Peak cgroup | File cache | Kernel (slab) | Spill disk | Spill reads / waits | Daemon CPU | Edits | Lost / doubled / wrong |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| R1 `gate2` | 1.44 s | 680.4 MB | 682.4 MB | 697.2 MB | 726.4 MB | 0.0 MB | 19.0 (17.4) MB | 0.0 MB | — | 51.3 s | 76,905 | 0 / 0 / 0 (3 s) |
| R1 `memory2` | 1.90 s | **158.4 MB** | **165.9 MB** | **173.0 MB** | **206.1 MB** | **0.0 MB** | 16.1 (15.7) MB | **0.0 MB** | **0 / 0** | 61.4 s | 77,096 | 0 / 0 / 0 (3 s) |
| R2 `memory2` | 1.61 s | **161.2 MB** | **168.3 MB** | **176.3 MB** | **210.2 MB** | **0.0 MB** | 17.6 (17.1) MB | **0.0 MB** | **0 / 0** | 60.9 s | 77,156 | 0 / 0 / 0 (3 s) |
| R2 `gate2` | 1.44 s | 679.6 MB | 681.9 MB | 694.8 MB | 722.2 MB | 0.0 MB | 16.8 (15.3) MB | 0.0 MB | — | 39.6 s | 77,112 | 0 / 0 / 0 (3 s) |
| R3 `gate2` | 1.43 s | 679.8 MB | 681.7 MB | 694.1 MB | 722.1 MB | 0.0 MB | 16.8 (15.3) MB | 0.0 MB | — | 44.3 s | 77,108 | 0 / 0 / 0 (3 s) |
| R3 `memory2` | 1.62 s | **160.4 MB** | **167.9 MB** | **176.5 MB** | **210.0 MB** | **0.0 MB** | 18.2 (17.6) MB | **0.0 MB** | **0 / 0** | 64.2 s | 77,026 | 0 / 0 / 0 (3 s) |

Comparison against earlier `memory` (`n1`, `b7084d5`): `n1` used `138 MB` RSS plus `267 MB` in the spill file (`old-<pid>`) cached in kernel page cache (~`405 MB` real RAM) and `27,423` spill read-backs. `memory2` uses **`173–177 MB` whole-cgroup total memory** at 2 minutes, **`0.0 MB` spill disk**, **`0.0 MB` file page cache**, and **`0` spill read-backs**, while completely closing Risk 5.

### 3. Idle (`nobody editing`, alternating, 8-vCPU ext4 timing box, whole-cgroup v2)

| Files | Build | Adopt | RSS / HWM | Whole cgroup | Anon | File cache | Kernel (slab) | Spill disk | Daemon CPU |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 10,000 | `gate2` | 0.34 s | 64.6 MB | 64.5 MB | 61.5 MB | 0.0 MB | 2.0 (1.8) MB | 0.0 MB | 0.34 s |
| 10,000 | `memory2` | 0.58 s | **17.8 MB** | **17.6 MB** | 14.7 MB | **0.0 MB** | 1.9 (1.8) MB | **0.0 MB** | 0.56 s |
| 40,000 | `gate2` | 1.25 s | 248.7 MB | 249.9 MB | 245.6 MB | 0.0 MB | 3.4 (2.8) MB | 0.0 MB | 1.37 s |
| 40,000 | `memory2` | 2.23 s | **60.4 MB** | **61.4 MB** | 57.2 MB | **0.0 MB** | 3.1 (2.8) MB | **0.0 MB** | 2.36 s |

### 4. Time per save (`sim::bench::bench`, 100,000 saves, `UNCHECKED=1`, 3 alternating rounds)

| Round | `gate2` (`handle()` / head / stale / sweep / wall) | `memory2` (`handle()` / head / stale / sweep / wall) |
|---:|---|---|
| 1 | 34.3 µs (25.0 / 126.9) · 1,647 µs sweep · 8.9 s | 44.1 µs (33.4 / 149.9) · 1,762 µs sweep · 10.0 s |
| 2 | 34.0 µs (24.7 / 125.9) · 1,696 µs sweep · 8.8 s | 43.2 µs (32.8 / 146.2) · 1,729 µs sweep · 9.7 s |
| 3 | 34.1 µs (24.7 / 127.0) · 1,688 µs sweep · 8.8 s | 43.9 µs (33.3 / 148.7) · 1,777 µs sweep · 9.9 s |

All 6 runs reported `wrong 0, files with conflicts 0`. Moving head LZ4 compression to `"old"` in `b622fb7` cut `handle()` from `60.1–61.7 µs` (`853a5d6`) down to `43.2–44.1 µs`.

## Correctness checks on `memory2` tip (`9ce1973`)

Zero compiler warnings on both `cargo build --release` and `cargo check --release --features checked`.

| Check | Result |
|---|---|
| `RUNS=2000 cargo test --release` | **143 / 143 pass** (137 unit/sim + 6 CLI; includes `packing_changes_nothing` × 2,000, `spill_disk_loss_never_removes_peer_edits`, `concurrent_infer_and_undo_while_head_is_half_packed`, `crash_while_old_thread_holds_half_packed_head`, `a_disk_that_fails_costs_no_edit_and_no_daemon`, `hot_heads_compress_in_memory_without_touching_disk`, `lz4::tests::*`, `the_shortcuts_are_taken`) |
| `cargo test --release pairs -- --ignored` | **pass** (all 174,552 schedules) |
| `test/git.sh` | **8 / 8 `ok`** |
| `test/editors.sh` | **26 / 26 `ok`** |
| `test/table.sh` (3 rounds) | **3 / 3 `ok`** (`rows 480 LOST 0 doubled 0 conflicts 0 lines 482 of 482`) |
| `test/copied.py` | **2 / 2 `ok`** (`waited 41 ms`, `mine 1 times, other 1 times`) |
| `test/busy.py` | **2 / 2 `ok`** (`0 of 11` self-closed, `0 of 11` helper-closed) |
| `test/held.py` (normal & `child`, 12 s) | **2 / 2 `ok`** (`[1, 1, 1]` both) |
| `test/noted.py` | **`ok`** (`['line 20 theirs and ours']`) |
| `test/order.py` | **`ok`** (`20 files: right 20, conflict 0, wrong without a conflict 0`) |
| `test/soak.sh` (all 12 styles, 1 round) | **0 / 4,480 lost, 0 kept-aside, 0 duplicated** |
| `swarmd endure <dir> 1000 4000 1 2` | **29,779 edits, 0 lost, 0 doubled, 0 conflicts, 0 / 4,000 wrong (1 s settle), 0 spill reads** |
| `swarmd endure <dir> 10000 40000 2 15` (3 rounds) | **231,278 edits, 0 lost, 0 doubled, 0 conflicts, 0 / 120,000 wrong (3 s settle), 0 spill reads** |
| `swarmd endure <dir> 10000 40000 25 15` (steady state) | **996,385 edits, 0 lost, 0 doubled, 0 conflicts, 0 / 40,000 wrong (3 s settle), 0 spill reads** |

## Deferred until `answered` merges

- **Rebase onto `answered` + `remember_snapshot`:** `answered` inserts a snapshot version behind the head (`upto` arithmetic). Because a reverse delta at `q[i]` is encoded against `q[i + 1]`, inserting a snapshot between `q[head - 1]` and `q[head]` will need to either unpack/re-delta `q[head - 1]` against the inserted snapshot (or leave `q[head - 1]` as `Whole` if it was already a delta against the old head) before inserting. Wait for merge word before rebasing, then run `disk.sh` (10 alternating rounds).

## Next: speed ideas (getting `handle()` back to ≤ 34 µs without giving up memory)

Collected for the follow-up branch after `memory2` merges (no code in `memory2`):
1. **Offload reverse-delta computation to the `"old"` thread (~6–8 µs/save saved on merge thread):** When `pack_one()` retires `q[i]` (`chain < 32`), move `q[i].text` into `Raw::Pending(Arc<DeltaCell>)` holding `Before(prev_text)` and send `Job::Delta { cell, next }` to `"old"` (~150 ns on merge thread vs ~8 µs synchronous `delta()`). Concurrent `infer`/`undo` reads `Before(prev_text)` without waiting. On the 1 s `sweep()` over `self.warm`, replace finished `Raw::Pending` inline with `Text::Delta(sum, Raw::Ram(box))` so `Arc<DeltaCell>` never accumulates in steady state (≤ 670 cells ≈ 64 KB alive at once).
2. **Unwrap cooled `Raw::Mem(Arc<Head>)` inline in the 30 s sweep:** Once `"old"` finishes `Head::pack()` and drops its `Arc<Head>`, swap `Raw::Mem(h)` → `Raw::Lz4(packed)` inline, freeing ~88 B × 40,000 files (~3.5 MB) and removing a `Mutex` lock on cold reads.
3. **Avoid `Mutex` lock on the hot head fast path:** Keep `q.back()` as `Text::Plain(body)` on active saves and only hand it to `"old"` (`Raw::Mem`) in `sweep()` (or keep `Plain` on hot files within a byte cap tracked on `Core`), eliminating both the `Arc<Head>` allocation + channel send in `push()` (~0.4 µs) and the `Mutex` lock in `read_text()` on every save.
4. **Reuse `lines::sum` already computed during `is()` / `merge()`:** Pass the already-computed `sum` of `new` into `push()` instead of hashing `body` a second time (~0.3 µs).
5. **Steady-state metadata trimming (bonus if we also want < 300 MB at 25 min):** At 25 min, most of the ~375 MB RSS is not texts (~60 MB heads + ~25 MB deltas) but ~405,000 `Version` + `reads`/`old` entries (~290 MB). Compacting single-reader `Stamp` entries or indexing per-version metadata without per-stamp `HashMap` entries could cut steady-state RSS below 250 MB while making `sweep()` faster too.
