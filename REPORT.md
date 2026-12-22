# Memory (`memory2`): report

Branch `memory2` on top of `memory` (`0ee15f2`) with `gate2` (`2f0e4a9`) merged (`aa583ff`), plus Risk 5 fixed (`853a5d6`) and background LZ4 head caching + retired-head delta packing (`b622fb7`). Not pushed.

**10,000 agents, 40,000 files, 2 min (3 alternating rounds, whole-cgroup v2):**
- **RSS:** `679.6–680.4 MB` → **`158.4–161.2 MB`** (peak `681.7–682.4 MB` → **`165.9–168.3 MB`**, **4.2× smaller**)
- **Whole cgroup (`memory.current`):** `694.1–697.2 MB` → **`173.0–176.5 MB`** (peak `722.1–726.4 MB` → **`206.1–210.2 MB`**, **4.0× smaller**)
- **Spill disk (`old-<pid>`) & file page cache:** **`0.0 MB`** (down from `267 MB` spill disk / `27,423` spill read-backs on `memory` `n1`)
- **Idle (40,000 files, nobody editing):** `248.7 MB` RSS / `249.9 MB` cgroup → **`60.0–60.4 MB` RSS / `60.9–61.4 MB` cgroup** (`0.0 MB` file cache, `0.0 MB` spill; **4.1× smaller total memory**)
- **Idle (10,000 files, nobody editing):** `64.6 MB` RSS / `64.5 MB` cgroup → **`17.8 MB` RSS / `17.6 MB` cgroup** (`0.0 MB` file cache, `0.0 MB` spill; **3.7× smaller**)
- **`handle()` per save (`sim::bench::bench`, 100,000 saves, 3 alternating rounds):** `34.0–34.3 µs` → **`43.2–44.1 µs`** (`+9.6 µs`, sweeps `1.65–1.70 ms` → `1.73–1.78 ms`)
- **Edits lost across all 10k-agent rounds & full correctness suite:** **0** (`231,278` edits in 10k-agent endure, `174,552` exhaustive `pairs` schedules, `RUNS=2000` 141/141, `soak` all 12 styles 0/4,480 lost, `table` 3/3 0 lost, `git`/`editors`/`copied`/`busy`/`held`/`noted`/`order` all pass).
- **`disk.sh`:** Deferred until the `answered` gate fix lands on `gate2` / `main` (not yet merged as of `2f0e4a9`).

## What changed on `memory2`

| Commit | Change |
|---|---|
| `aa583ff` | Merge `gate2` (`2f0e4a9`) into `memory2`, keeping compact `At`, `Few<T>`, `pack::Text`, `Spill`, and all `gate2` fixes and `--features checked` checks |
| `853a5d6` | Fix Handover Risk 5: add zero-dependency `src/lz4.rs` (tested with random/edge/8 MB/damaged inputs), keep current file heads LZ4-compressed in RAM instead of spilling them to `old-<pid>`, add `Core::mend()` defense-in-depth disk recovery, and add regression test `sim::packed::spill_disk_loss_never_removes_peer_edits` |
| `b622fb7` | Keep actively saved current heads plain in `Raw::Mem(Arc<Head>)` up to `NEAR = 16 MB` / `SOON = 30 s` and LZ4-compress cooled heads on the existing `"old"` background thread (eliminating synchronous LZ4 on `handle()`), convert retired heads (`Raw::Mem`/`Raw::Lz4`/`Raw::Ram`) into reverse `Text::Delta`s when `chain < 32`, and remove the unused `Core.texts` map |

### Risk 5 (spill disk losing a file's current text)

**The bug:** On `memory` (`0ee15f2`), quiet files' current versions (`q.back()`) were written to the unlinked spill file `old-<pid>` and dropped from RAM. If the spill disk later failed or returned corrupt bytes for a file's current text, `Core::mend()` popped the unreadable head (or forgot the file), leaving an older version (or nothing) as head. Because the user's file on disk had already been overwritten by the next writer (either via `rename(tmp, p)` or `O_TRUNC` in place), `mend()` could not recover peer edits from disk, and a colliding save from an older version silently erased peers' edits. Even for an untouched adopted file (`v0`), losing `v0` before Peer B saved `v1` caused Peer A's colliding save from `v0` to pick `base = v1 == head` and overwrite Peer B's edit.

**Failing test first:** `sim::packed::spill_disk_loss_never_removes_peer_edits` (`src/sim/packed.rs`) tests:
1. Two peers edit a file, the history packs, every spilled slot on disk is corrupted (`Core::spoil_disk`), then a third agent saves from the original version (both by rename and in place). On `aa583ff` (before the fix), this failed immediately (`by_rename=true lost peer edit` — peers `200` and `300` vanished).
2. Untouched adopted file: A and B read `v0`, spill disk corrupts every spilled slot, B saves `v1`, then A saves from `v0`. Both edits must survive.
3. Defense-in-depth in `Core::mend()`: if a current slot ever becomes unreadable while the user's file on disk still holds that version (e.g. displaced write), `mend()` recovers it from disk by matching `stamp` or `(len, whole_sum)`.

**The fix:**
- **Current heads never go to the spill disk.** Adopted untouched files (`Why::Found`) are packed directly into `Raw::Lz4` / `Raw::Ram` in memory. Active saves (`!found`) wrap the current head in `Raw::Mem(Arc<Head>)` (zero-copy `Plain(Bytes)` while hot within `NEAR = 16 MB` and `SOON = 30 s`), and the `"old"` thread LZ4-compresses any live head once it cools or exceeds the hot budget. Retired heads (`Arc::strong_count == 1`) are dropped without compressing.
- **Retired heads become reverse deltas.** Previously, `pack_one()` returned early on any non-`Plain` version, leaving every retired head on quiet files as a full copy (which is why `memory` `n1` wrote `267 MB` to `old-<pid>` in 2 minutes). `memory2` converts retired `Raw::Mem`/`Raw::Lz4`/`Raw::Ram` heads into reverse `Text::Delta`s (~45–80 bytes in RAM) whenever `chain < 32`.
- **Spill disk is now used only for rare large non-head deltas (`> 512 B`) or `CHAIN = 32` non-head anchors.** Even if the spill file fails completely, every file's current text stays intact in RAM so peers' edits are never removed.
- **Zero-dependency LZ4 (`src/lz4.rs`):** Checked with `lz4::tests::roundtrip_edge_cases_and_8mb` (empty, 1 byte, incompressible, long runs, exact block edges, 8 MB, non-UTF-8, 200 random inputs) and `lz4::tests::damaged_inputs_return_error_never_panic` (truncated, corrupted offsets/lengths, oversized claims, 500 fuzzed inputs).

## Measurements (`memory2` `b622fb7` vs `gate2` `2f0e4a9`)

All timed comparisons were run on the same 8-vCPU ext4 timing box in alternating turns under `bench.lock`, with each daemon in its own systemd cgroup v2 (`MemoryAccounting=yes`, `MemoryMax=6G`, `SWARM_COUNT=1`).

### 1. 10,000 agents, 40,000 files, 2 min, pause 15 (`endure 10000 40000 2 15`)

Three alternating rounds (`R1: gate2 → memory2`, `R2: memory2 → gate2`, `R3: gate2 → memory2`):

| Round & build | Adopt | End RSS | Peak RSS (HWM) | End cgroup | Peak cgroup | File cache | Kernel (slab) | Spill disk | Spill reads / waits | Daemon CPU | Edits | Lost / doubled / wrong |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| R1 `gate2` | 1.44 s | 680.4 MB | 682.4 MB | 697.2 MB | 726.4 MB | 0.0 MB | 19.0 (17.4) MB | 0.0 MB | — | 51.3 s | 76,905 | 0 / 0 / 0 (3 s) |
| R1 `memory2` | 1.90 s | **158.4 MB** | **165.9 MB** | **173.0 MB** | **206.1 MB** | **0.0 MB** | 16.1 (15.7) MB | **0.0 MB** | **0 / 0** | 61.4 s | 77,096 | 0 / 0 / 0 (3 s) |
| R2 `memory2` | 1.61 s | **161.2 MB** | **168.3 MB** | **176.3 MB** | **210.2 MB** | **0.0 MB** | 17.6 (17.1) MB | **0.0 MB** | **0 / 0** | 60.9 s | 77,156 | 0 / 0 / 0 (3 s) |
| R2 `gate2` | 1.44 s | 679.6 MB | 681.9 MB | 694.8 MB | 722.2 MB | 0.0 MB | 16.8 (15.3) MB | 0.0 MB | — | 39.6 s | 77,112 | 0 / 0 / 0 (3 s) |
| R3 `gate2` | 1.43 s | 679.8 MB | 681.7 MB | 694.1 MB | 722.1 MB | 0.0 MB | 16.8 (15.3) MB | 0.0 MB | — | 44.3 s | 77,108 | 0 / 0 / 0 (3 s) |
| R3 `memory2` | 1.62 s | **160.4 MB** | **167.9 MB** | **176.5 MB** | **210.0 MB** | **0.0 MB** | 18.2 (17.6) MB | **0.0 MB** | **0 / 0** | 64.2 s | 77,026 | 0 / 0 / 0 (3 s) |

Per-thread CPU breakdown on `memory2` (2 min):
- Gate thread: `32.1–34.4 s` (vs `gate2`: `27.8–36.7 s`)
- Merge thread (`Core`): `16.9–17.7 s` (vs `gate2`: `10.1–12.2 s`, `+5.5–6.8 s` for computing reverse deltas on retired heads)
- Background `"old"` thread: `9.1–9.8 s` (LZ4-packing cooled heads off the merge thread)
- Settle time after `endure` stops: `3 s` on both builds in every round.

Comparison against earlier `memory` (`n1`, `b7084d5`): `n1` reported `138 MB` RSS, plus `267 MB` in the spill file (`old-<pid>`) cached in kernel page cache (~`405 MB` real RAM) and `27,423` spill read-backs. `memory2` uses **`173–177 MB` whole-cgroup total memory** (less than half of `n1`'s real RAM footprint), **`0.0 MB` spill disk**, **`0.0 MB` spill page cache**, and **`0` spill read-backs**, while completely closing Risk 5.

### 2. Idle (`nobody editing`, alternating, whole-cgroup v2)

| Files | Build | Adopt | RSS / HWM | Whole cgroup | Anon | File cache | Kernel (slab) | Spill disk | Daemon CPU |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 10,000 | `gate2` | 0.34 s | 64.6 MB | 64.5 MB | 61.5 MB | 0.0 MB | 2.0 (1.8) MB | 0.0 MB | 0.34 s |
| 10,000 | `memory2` | 0.58 s | **17.8 MB** | **17.6 MB** | 14.7 MB | **0.0 MB** | 1.9 (1.8) MB | **0.0 MB** | 0.56 s |
| 40,000 | `gate2` | 1.25 s | 248.7 MB | 249.9 MB | 245.6 MB | 0.0 MB | 3.4 (2.8) MB | 0.0 MB | 1.37 s |
| 40,000 | `memory2` | 2.23 s | **60.4 MB** | **61.4 MB** | 57.2 MB | **0.0 MB** | 3.1 (2.8) MB | **0.0 MB** | 2.36 s |

(In the three `endure` pre-run idle checks at 40,000 files: `gate2` `248.7 MB RSS / 249.8–250.3 MB cg`, `memory2` `60.0 MB RSS / 60.9–61.3 MB cg`.)

### 3. Time per save (`sim::bench::bench`, 100,000 saves, `UNCHECKED=1`, 3 alternating rounds)

| Round | `gate2` (`handle()` / head / stale / sweep / wall) | `memory2` (`handle()` / head / stale / sweep / wall) |
|---:|---|---|
| 1 | 34.3 µs (25.0 / 126.9) · 1,647 µs sweep · 8.9 s | 44.1 µs (33.4 / 149.9) · 1,762 µs sweep · 10.0 s |
| 2 | 34.0 µs (24.7 / 125.9) · 1,696 µs sweep · 8.8 s | 43.2 µs (32.8 / 146.2) · 1,729 µs sweep · 9.7 s |
| 3 | 34.1 µs (24.7 / 127.0) · 1,688 µs sweep · 8.8 s | 43.9 µs (33.3 / 148.7) · 1,777 µs sweep · 9.9 s |

All 6 runs reported `wrong 0, files with conflicts 0`. Before `b622fb7` (when `853a5d6` ran synchronous LZ4 on `handle()`), `handle()` was `60.1–61.7 µs/save`; moving head compression to the `"old"` thread with a `16 MB` hot cache brought it down to `43.2–44.1 µs/save`, matching the handover branch's overhead (`+9.6 µs/save` for computing reverse deltas on retired heads) while keeping sweeps nearly unchanged (`+0.08 ms`).

## Correctness checks on `memory2` tip (`b622fb7`)

Zero compiler warnings on both `cargo build --release` and `cargo check --release --features checked`.

| Check | Result on `b622fb7` |
|---|---|
| `RUNS=2000 cargo test --release` | **141 / 141 pass** (135 unit/sim + 6 CLI; includes `packing_changes_nothing` × 2,000, `spill_disk_loss_never_removes_peer_edits`, `a_disk_that_fails_costs_no_edit_and_no_daemon`, `hot_heads_compress_in_memory_without_touching_disk`, `lz4::tests::*`, `the_shortcuts_are_taken`) |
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

## Deferred

- **`test/disk.sh` (10 alternating rounds against base):** Deferred per instructions until the `answered` fix lands on `gate2` / `main`. Note that because `memory2` no longer writes current heads to `old-<pid>` (0 bytes written to spill disk in all 10k-agent `endure` runs), `memory2` no longer adds spill-file write pressure to a stalling disk either.
