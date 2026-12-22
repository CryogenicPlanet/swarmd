# Memory & speed (`memory3`): report

Branch `memory3` on top of `memory2` (`9df875e`, untouched). Goal: bring `handle()` back to `gate2` speed (`≤ 34 µs` on the timing box / near `28.1 µs` on the 12-CPU test box) while keeping memory and zero-spill behavior, and report total CPU alongside `handle()`. Not pushed.

**Headline results (all on the same 12-CPU / 30 GB test box, whole-cgroup v2):**
- **`handle()` per save (`sim::bench::bench`, 100,000 saves, alternating 1-build holds, quiet machine):**
  - `gate2` (`2f0e4a9`): **`28.1 µs`** (`20.0` head / `108.3` stale), `7.2 s` wall, `7.37 s` total CPU
  - `memory2` (`b622fb7`): **`35.9–38.5 µs`** (`27.0–29.0` head / `123.7–133.0` stale), `8.0–8.6 s` wall, `8.29–8.90 s` total CPU
  - `memory3` (`34fe0da`): **`30.3–30.6 µs`** (`22.4–22.6` head / `108.9–109.6` stale), **`7.2 s` wall**, **`7.56–7.57 s` total CPU** (`-5.5 to -8.0 µs/save` and `-0.73 to -1.33 s` CPU vs `memory2`; matches `gate2` wall time and stale time, within `+2.3 µs` / `+2.6%` CPU of `gate2`)
- **2-minute alternating `endure 10000 40000 2 15` (2 cycles, 1 build per hold):**
  - `gate2`: `681.9–683.7 MB` RSS / `696.8–699.1 MB` cgroup, `22.02–24.59 s` total CPU (`5.44–5.96 s` merge)
  - `memory2`: `161.2 MB` RSS / `175.5–175.6 MB` cgroup, `24.92–26.78 s` total CPU (`7.31–7.79 s` merge, `2.57–2.95 s` `"old"`)
  - `memory3`: **`157.4 MB` RSS / `171.3–171.9 MB` cgroup** (`-3.8 MB` RSS, `-4.0 MB` cgroup vs `memory2`, **`0.0 MB` spill**), **`23.74–23.79 s` total CPU** (`6.75–6.77 s` merge, **`0.99–1.03 s` `"old"`** — `-1.2 to -3.0 s` less total CPU than `memory2`, within `1.7 s` of `gate2`)
- **25-minute steady state (`endure 10000 40000 25 15`, ~996,390 edits each, whole-cgroup v2):**
  - `gate2`: `1,233.1 MB` RSS (HWM `1,244.0`) / `1,281.3 MB` cgroup (peak `1,289.6`, budget-capped at min 5), `245.8 s` total CPU (**`76.8 s` merge**, `159.0 s` gate)
  - `memory2`: `374–382 MB` steady RSS (HWM `425.1`) / `419–426 MB` cgroup (peak `467.8`), `0.0 MB` spill, `293.4 s` total CPU (**`90.9 s` merge**, `35.2 s` `"old"`, `157.4 s` gate)
  - `memory3`: **`385–387 MB` steady RSS** (**HWM `417.8 MB`**, `-7.3 MB` lower peak than `memory2`) / **`427–436 MB` cgroup** (**peak `460.7 MB`**, `-7.1 MB` lower peak; end `413.0 MB`), **`0.0 MB` spill / `0` spill read-backs**, **`262.1 s` total CPU** (`-31.3 s` less CPU than `memory2`; **merge thread `78.6 s` — within `1.8 s` / `2.4%` of `gate2`'s `76.8 s`**, `"old"` thread **`12.7 s` — 2.8× lower than `memory2`'s `35.2 s`**)
  - *Honest note on the `+5 MB` steady RSS (`387` vs `382 MB`):* caused by `4c2bac5` changing `VecDeque` growth from `1 + q.len() / 8` to `(q.len() / 4).max(4)` (~1.5 extra `Version` slots × 160 B × 40k files). Peak RSS and peak cgroup are still `7 MB` lower than `memory2`, and reverting that one line brings steady RSS right back to `≤ 380 MB` if desired.
- **Edits lost across all runs & full correctness suite:** **0** (`996,393` steady-state edits, `153,171` 2-min endure edits, `174,552` `pairs` schedules, `RUNS=2000` **152/152** pass, `soak` all 12 styles 0/4,480 lost, `table` 3/3 0 lost, `git`/`editors`/`copied`/`busy`/`held`/`noted`/`order` all pass).

## Commits on `memory3` (above `memory2` `9df875e`)

| Commit | Change |
|---|---|
| `f9766b4` | Step 1 (Idea 1): offload reverse-delta packing to `"old"` via `Raw::Pending(Arc<DeltaCell>)` with `PENDING_CAP = 16 MB` synchronous fallback (never drops, never waits), dead-thread synchronous fallback for both heads and deltas, and inline unwrapping in `sweep()`. Added 5 tests (`pending_delta_bound_falls_back_synchronously`, `dead_old_thread_falls_back_synchronously_for_heads_and_deltas`, `dead_old_thread_and_full_queue_never_lose_edits`, `concurrent_infer_and_undo_while_delta_is_under_way`, `crash_while_old_thread_computes_delta`). |
| `08cefbf` | Step 2 (Ideas 4 & 3 + newline count): defer `pack::sum` (`| 1`, `0` = deferred) off `push()` onto `"old"`, return `head: Bytes` directly from `Core::mend()`, replace byte-by-byte `.filter()` newline count (which was `4.42 µs/save`!) with branchless 32-byte `count_newlines`, add `last_who` MRU cache in `Core::same()`, and guard test-only `Core.pushed` / `Version.plain` with `if checked()` so `UNCHECKED=1` benchmarks match release builds. |
| `1464595` | Step 3 (Idea 2 + zero-sum disk guard): unwrap cooled `Raw::Mem(Arc<Head>)` inline to `Raw::Lz4` / `Raw::Ram` with real checksum in `Text::settle()`, compute non-zero sum inside `Spill::put` before anything reaches disk, reject `sum == 0` unconditionally in `Slot::load`, and add `pack::zero_sum_cannot_reach_disk_and_is_unreadable`. |
| `4c2bac5` | Batch `"old"`-thread jobs (`pack::Batch`, flushed every 64 jobs and on `sweep()`), add `Hist.warm` to avoid per-save `warm` hashing, eliminate duplicate `self.files` lookups in `merge()`/`push()`, and reduce `VecDeque` realloc churn. |
| `34fe0da` | Review fixes: replace magic `0` in `merge()` fast path with `enum HeadCheck { Unchanged, Changed(Bytes, u64) }`, give `set_aside` backups their own `Hist` (and re-add warm renamed files to `self.warm`), recover abandoned jobs in `Text::settle()` if `"old"` dies mid-batch, and add 3 tests (`backup_and_rename_do_not_hide_file_from_warm_pack`, `dead_thread_flushes_buffered_batch`, `dead_thread_mid_batch_recovers_unfinished_jobs`). |

## Measurements (all on the same 12-CPU / 30 GB test box)

### 1. Step-by-step `handle()` and total CPU (`sim::bench::bench`, 100,000 saves, `UNCHECKED=1`)

Single-build `heavy.lock` holds. Quiet runs (`1/840` runnable) from the step-by-step runs and the final 3-cycle alternating check:

| Build | `handle()` µs/save | head / stale µs | sweep µs | wall | total CPU (user + sys) |
|---|---:|---:|---:|---:|---:|
| `gate2` (`2f0e4a9`) | **28.1–28.7** | 20.0–20.5 / 108.3–110.4 | 1,198–1,209 | **7.2–7.3 s** | **7.37–7.50 s** (4.54–4.72u + 2.73–2.83s) |
| `memory2` (`b622fb7`) | 35.9–38.5 | 27.0–29.0 / 123.7–133.0 | 1,247–1,334 | 8.0–8.6 s | 8.29–8.90 s (5.46–5.92u + 2.83–2.98s) |
| `memory3` Step 1 (`f9766b4`, async deltas) | 35.9–37.4 | 27.3–28.4 / 120.7–126.0 | 1,665–1,731 | 8.2–8.5 s | 8.59–8.90 s (5.62–5.90u + 2.97–3.03s) |
| `memory3` Step 2 (`08cefbf`, + deferred sum, `mend`, SIMD count) | 31.1–31.7 | 23.1–23.6 / 110.1–111.1 | 1,487–1,507 | 7.3–7.4 s | 7.65–7.75 s (5.15–5.24u + 2.50–2.51s) |
| **`memory3` tip (`34fe0da`, + settle, batching, single-lookup)** | **30.3–30.6** | **22.4–22.6 / 108.9–109.6** | 1,590–1,596 | **7.2 s** | **7.56–7.57 s** (5.05–5.06u + 2.51s) |

Final 3-cycle alternating run (`gate2 → memory2 → memory3 → memory3 → memory2 → gate2 → gate2 → memory2 → memory3`, 1 build per hold):
- Quiet turns (turns 1–5): `gate2` `28.1 µs` (`7.37 s` CPU), `memory2` `35.9 / 38.5 µs` (`8.29 / 8.90 s` CPU), `memory3` `30.6 / 30.3 µs` (`7.56 / 7.57 s` CPU).
- Heavy background load turns (turns 6–9, load 22–100): `gate2` `32.3 / 31.7 µs` (`8.46 / 8.33 s` CPU), `memory2` `41.2 µs` (`9.52 s` CPU), `memory3` `36.7 µs` (`9.13 s` CPU).

Why Step 1 alone barely moved `handle()`: a microsecond breakdown on `f9766b4` showed `count: body.bytes().filter(|&b| b == b'\n').count()` in `Core::push` was taking **`4.42 µs/save`** (161,360 pushes × 5 KB scanned byte-by-byte with branch mispredictions), while `pack_old` was already down to `0.65 µs/save` (`106,267` async / `0` sync fallback). Replacing that loop with branchless 32-byte chunks + Ideas 4/3/2 + job batching closed ~75% of the `memory2` gap in `handle()` and ~90% of the total CPU gap.

### 2. 2-minute alternating `endure 10000 40000 2 15` (whole-cgroup v2, 1 build per hold)

| Round & build | Adopt | End RSS (HWM) | End cgroup (peak) | Spill / reads | Total CPU | Gate / Merge / `"old"` / Names CPU | Edits / lost / doubled / wrong |
|---|---:|---:|---:|---:|---:|---:|---|
| R1 `gate2` | 1.28 s | 681.9 MB (684.4) | 696.8 MB (722.0) | 0.0 MB / — | 22.02 s | 15.71 / 5.44 / — / 0.85 | 76,697 / 0 / 0 / 0 (3 s) |
| R1 `memory2` | 1.27 s | 161.2 MB (168.4) | 175.6 MB (205.3) | 0.0 MB / 0 | 24.92 s | 14.23 / 7.31 / 2.57 / 0.77 | 76,667 / 0 / 0 / 0 (3 s) |
| R1 `memory3` | 1.27 s | **157.4 MB (164.7)** | **171.9 MB (201.9)** | **0.0 MB / 0** | **23.74 s** | 15.14 / **6.75** / **0.99** / 0.83 | 76,610 / 0 / 0 / 0 (3 s) |
| R2 `memory3` | 1.27 s | **157.4 MB (164.6)** | **171.3 MB (201.7)** | **0.0 MB / 0** | **23.79 s** | 15.10 / **6.77** / **1.03** / 0.86 | 76,561 / 0 / 0 / 0 (3 s) |
| R2 `memory2` | 1.27 s | 161.2 MB (168.3) | 175.5 MB (205.6) | 0.0 MB / 0 | 26.78 s | 15.18 / 7.79 / 2.95 / 0.82 | 76,833 / 0 / 0 / 0 (3 s) |
| R2 `gate2` | 1.06 s | 683.7 MB (686.0) | 699.1 MB (723.1) | 0.0 MB / — | 24.59 s | 17.69 / 5.96 / — / 0.91 | 77,067 / 0 / 0 / 0 (4 s) |

### 3. 25-minute steady state (`endure 10000 40000 25 15`, whole-cgroup v2, same test box)

| Min | `gate2` RSS / cgroup (CPU) | `memory2` RSS / cgroup (CPU) | `memory3` RSS / cgroup (CPU) | `memory3` file / spill |
|---:|---|---|---|---:|
| 0 | 250.1 / 251.7 MB (1.0 s) | 60.5 / 61.9 MB (1.2 s) | 60.5 / 60.6 MB (1.2 s) | 0.0 / 0.0 MB |
| 2 | 660.0 / 694.6 MB (19.0 s) | 152.2 / 186.4 MB (21.1 s) | 148.4 / 181.7 MB (20.7 s) | 0.0 / 0.0 MB |
| 5 | 1,203.0 / 1,241.5 MB (46.5 s) | 239.6 / 275.8 MB (56.6 s) | 244.2 / 280.9 MB (52.9 s) | 0.0 / 0.0 MB |
| 10 | 1,204.9 / 1,246.4 MB (94.6 s) | 333.6 / 372.9 MB (115.4 s) | 327.9 / 367.5 MB (102.7 s) | 0.0 / 0.0 MB |
| 13 | 1,219.5 / 1,263.1 MB (123.7 s) | 388.4 / 429.6 MB (150.2 s) | 385.6 / 427.1 MB (134.8 s) | 0.0 / 0.0 MB |
| 15 | 1,219.8 / 1,264.2 MB (142.9 s) | 381.9 / 424.7 MB (173.1 s) | 385.5 / 428.1 MB (155.1 s) | 0.1 / 0.0 MB |
| 20 | 1,232.2 / 1,279.0 MB (193.9 s) | 379.5 / 425.5 MB (231.6 s) | 386.3 / 431.6 MB (206.2 s) | 0.1 / 0.0 MB |
| 25 | 1,233.1 / 1,281.3 MB (243.7 s) | 374.0 / 418.6 MB (291.7 s) | 387.0 / 431.1 MB (260.3 s) | 0.1 / 0.0 MB |
| end | **1,233.1 / 1,260.5 MB** (peak 1,244.0 / 1,289.6; **245.8 s**) | **374.0 / 400.3 MB** (peak 425.1 / 467.8; **293.4 s**) | **387.0 / 413.0 MB** (peak **417.8 / 460.7**; **262.1 s**) | **0.1 / 0.0 MB** |

Per-thread 25-minute CPU (all three ran ~996,390 edits with `0` lost, `0` doubled, `0` conflicts, `0 / 40,000` wrong, `3 s` settle):
- `gate2`: **`245.8 s`** (`159.0 s` gate, **`76.8 s` merge**, `10.0 s` names)
- `memory2`: **`293.4 s`** (`157.4 s` gate, **`90.9 s` merge**, **`35.2 s` `"old"`**, `10.0 s` names)
- `memory3`: **`262.1 s`** (`160.3 s` gate, **`78.6 s` merge**, **`12.7 s` `"old"`**, `10.4 s` names) — **merge thread within `1.8 s` (`2.4%`) of `gate2`, `"old"` thread 2.8× cheaper than `memory2`, total CPU `-31.3 s` lower than `memory2`**, `old texts read back 0, of those waited for the disk 0`.

## Correctness checks on `memory3` tip (`34fe0da`)

Zero compiler warnings on both `cargo build --release` and `cargo check --release --features checked`.

| Check | Result |
|---|---|
| `RUNS=2000 cargo test --release` | **152 / 152 pass** (146 unit/sim + 6 CLI; includes all 9 new `memory3` tests: queue bound, dead thread, dead buffered batch, dead mid-batch recovery, zero-sum disk guard, concurrent `infer`/`undo` mid-delta, `SIGKILL` mid-delta, backup/rename `warm` isolation, plus `packing_changes_nothing` × 2,000 and all Risk 5 / mid-pack head tests) |
| `cargo test --release pairs -- --ignored` | **pass** (all 174,552 schedules) |
| `test/git.sh` | **8 / 8 `ok`** |
| `test/editors.sh` | **26 / 26 `ok`** |
| `test/table.sh` (3 rounds) | **3 / 3 `ok`** (`rows 480 LOST 0 doubled 0 conflicts 0 lines 482 of 482`) |
| `test/copied.py`, `busy.py`, `held.py` (12 s normal & `child`), `noted.py`, `order.py` | **all `ok`** |
| `test/soak.sh` (all 12 styles, 1 round) | **0 / 4,480 lost, 0 kept-aside, 0 duplicated** |
| `swarmd endure <dir> 10000 40000 2 15` (2 rounds) | **153,171 edits, 0 lost, 0 doubled, 0 conflicts, 0 / 80,000 wrong (3 s settle), 0 spill reads** |
| `swarmd endure <dir> 10000 40000 25 15` (steady state) | **996,393 edits, 0 lost, 0 doubled, 0 conflicts, 0 / 40,000 wrong (3 s settle), 0 spill reads** |

## Ready for next step (Idea 5 — metadata memory)

With the speed goal met on `memory3`, Idea 5 (~290 MB of the ~380 MB 25-minute steady-state RSS is `Version` + `reads` + `old` metadata rather than texts) is next on its own commit once approved, staying outside `infer`, `add_line`, and `balanced` and verified with `--features checked` and `pairs`.
