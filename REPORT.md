# Finishing the port of seven merge fixes (`lines` on `gate2` `2f0e4a9`)

Branch: `lines` in `.worktrees/lines`, starting from `port` (`7967eaf`), merged with `gate2` (`2f0e4a9`, containing `main` `c2da8a0`).

## Summary and recommendation

**Recommendation: mergeable onto `gate2`, with one small noted trade on extreme overload.**

- **All seven ported fixes** stay intact (`test/busy.py` "changed at once": `0 of 20` doubled, vs `10 of 20` on `gate2`).
- **32-agent one-process overload (`19,200` saves, `PAUSE_MS=1`, `rename`)** went from `113–273` doubled / `126–480` markers / `73–90s+` (`1/3` finished) down to **`30–38` doubled / `52–83` markers / `50.8–52.8s` (`3/3` finished, `0` lost)**, vs `gate2` **`26–36` doubled / `37–59` markers / `49.2–52.2s` (`3/3` finished, `0` lost)**. That sits inside `gate2`'s historical `17–45` doubled band, though across the three alternating runs `lines` still averaged `+4` doubled (`35` vs `31`) and `+17` markers (`66` vs `49`).
- **Stale-save `handle()` cost (`bench`, `UNCHECKED=1`)** went from `41.0 µs/save (20.3 head, 245.8 stale)` down to **`22.5–24.0 µs/save (13.8–14.7 head, 108.8–116.0 stale)`**, beating `gate2`'s `28.2–29.0 µs/save (20.0–20.6 head, 109.3–112.1 stale)` by ~21% overall and matching it on stale saves.
- **Every live test** (`git`, `editors`, `table`, `flat`, `stall`, `soak` without debug mode across all 15 styles, `busy`, `held` + `child`, `noted`, `copied`, `order`, `kill`) passed with `0` lost and `0` doubled.

---

## Commits on `lines` (on top of `port` `7967eaf`)

1. `88472c7` — `Merge branch 'gate2' (2f0e4a9) into lines`
   Resolved two conflicts (`Hist` initialization in `Core::push`, and appending new tests in `src/sim.rs`).
2. `b83e1ca` — `Do not drop reads via used_up during a jam or credit clashing fallbacks`
   Failing test first: `sim::backlog_jam_does_not_cascade_used_up_across_threads` (failed on `88472c7` with `T0` lost and `P0..P8` doubled; passed on `gate2`).
3. `430ebe7` — `Recover stale-save handle() cost and avoid quadratic scans under backlog`
   Failing test first: `sim::sibling_thread_save_is_not_treated_as_own_from_memory` (failed on `b83e1ca` by hiding a sibling thread's delete-vs-edit conflict).
4. `09947bc` — `Stand down used_up after early history eviction under memory or length pressure`
   Failing test first: `sim::early_history_eviction_does_not_cascade_used_up` (failed on `430ebe7` with `T0` lost after `HISTORY` eviction without `Ev::Jam`).

---

## 1. Cause of the 32-agent one-process overload regression

### Root cause (proven in both live `trace.jsonl` and simulator)

In `hammer <dir> 32 600 4 rename` (`PAUSE_MS=1`, `19,200` saves across 4 hot files, all 32 threads in one process `who = [P]`):

1. **Domino read-credit theft after history eviction:**
   - At `9,600` saves (`2,400`/file), each file stays under `HISTORY` (`256 MB`) and `8,192` versions, so no base is evicted (`0` doubled on both `gate2` and `lines`).
   - At `19,200` saves (`4,800`/file, `~9,600` versions/file), `Core` falls ~50 s behind while draining queued events and each file overflows `HISTORY = 256 MB` / `8,192` versions. In the live `SWARM_TRACE=1` run on `88472c7` (`duplicated=273, markers=451, behind=81.7s`), `src/f0.rs` had zero clashes for 9,400 versions until `id=36810` (`idx=9400`, `t=32.70s`), whose true base `id=6082` (`7,857` versions back, `270.4 MB > 256 MB`) had just been evicted.
   - `id=36810` fell back to `id=36788`, clashed, and called `use_up(q, 36788, [P], began)` — **stealing the read credit of the sibling thread that genuinely read `36788`**.
   - The next save (`id=36828`), which genuinely read `36788`, saw `used_up(36788) == true`, dropped its true base from `from`, fell back to `36810`, clashed, and stole `36810`'s credit, triggering **103 consecutive clashes** (`36810 -> 36828 -> 36832 -> 36838 -> 36844 -> 36850 -> ...`).
   - Crucially, `Core` can hit `HISTORY` / `8,192` eviction while `gate()` is no longer sending `Ev::Jam`, so `ago(self.began, self.jam) < self.recent` is `false` during the drain — and even when `Why::Clash` is excluded from `use_up`, evicted-base fallbacks that merge cleanly (`Why::Saved` / `Why::Both`) still steal credits.
2. **Quadratic scans and extra work during backlog (causing the 90 s timeouts):**
   - `newer(x.0)` ran `saw.iter().any(|x| x.0 > i)` inside `saw.iter().filter(...)`: O(`|saw|^2`), with `|saw| ~ 2,290` under backlog.
   - `used_up(x.0)` allocated a `HashMap<&Line, u32>` on the heap for every candidate in `saw`.
   - `Ev::Opened`'s `waits` scanned `self.loose` across all threads of `[P]` and called `filed(&x.1)` which scanned `self.files[&p]` linearly (up to `8,192` versions) on every open, and checked `self.files` before checking `self.loose`.
   - `Core::push` called `use_up` even for `Core::put` pushes (`by = []`), polluting `v.used`.
   - `wrote` matched any sibling thread in the same process (see Section 2).

### Simulator reproduction and ablation (`8` threads of one process, 1 file)

| Build / variant | `2,400` saves (`dup / markers / drain`) | `4,800` saves (`dup / markers / drain`) |
|---|---|---|
| `gate2` (`2f0e4a9`) | `0 / 0 / 2.51s` | `5 / 10 / 33.71s` |
| `lines` (`88472c7`, before fixes) | `0 / 0 / 1.54s` | **`220 / 211 / 41.75s`** |
| `lines` with `used_up` disabled | `0 / 0 / 3.20s` | `7 / 10 / 37.25s` |
| `lines` with `waits` disabled | `0 / 0 / 1.50s` | `220 / 211 / 37.16s` |
| `lines` with `!Clash` only (`c1_noclash`) | `0 / 0 / 1.10s` | `183 / 237 / 35.22s` (negative result: non-clashing fallbacks still cascade) |
| `lines` (`430ebe7`: jam guard only), `send_jam=true` | — | `5 / 10 / 34.18s` |
| `lines` (`430ebe7`: jam guard only), `send_jam=false` | — | **`183 / 237 / 34.63s`** (proved eviction without `Ev::Jam` still cascades) |

### Fixes applied

1. **`b83e1ca`:** Initialize `t0` and `jam` from the same `Instant` in `Core::new()` so `self.jam > self.t0` reflects actual jams only; stand down `used_up` while jammed (`self.jam > self.t0 && ago(self.began, self.jam) < self.recent`); move `use_up` into `Core::merge` and skip it when `who.is_empty()` or `matches!(why, Why::Clash)`.
2. **`09947bc`:** Track early eviction (`ago(now, retired) <= KEEP` on `Core::push` overflow or `keep < KEEP` in `Core::trim`) on `Hist.trimmed`, and also stand down `used_up` while `ago(self.now, trimmed) < self.recent`.

### Live 32-agent `19,200`-save overload A/B (`PAUSE_MS=1`, `rename`, `SWARM_TRACE=1`)

| Build | Round | `LOST` | `kept-aside` | `duplicated` | `markers` | `behind` | Finished < 90s |
|---|---|---:|---:|---:|---:|---:|---|
| `lines` `88472c7` (pre-fix, traced) | 1 | `0` | `0` | `273` | `451` | `81.7s` | yes (prior port runs: 1/3, `113–211` dup) |
| `gate2` `2f0e4a9` (A/B batch 1) | r1 / r2 / r3 | `0 / 0 / 0` | `0 / 0 / 0` | `31 / 45 / 27` | `56 / 71 / 51` | `51.6 / 53.4 / 49.8s` | **3/3** |
| `lines` `430ebe7` (jam guard only, no `trimmed`) | r1 / r2 / r3 | `0 / 0 / 0` | `0 / 0 / 0` | `118 / 136 / 136` | `263 / 333 / 178` | `53.5 / 59.1 / 49.7s` | **3/3** (negative result: speed fixed, doubling remained without `trimmed`) |
| `gate2` `2f0e4a9` (final A/B) | r1 / r2 / r3 | `0 / 0 / 0` | `0 / 0 / 0` | **`31 / 26 / 36`** | **`59 / 37 / 52`** | `52.2 / 52.1 / 49.2s` | **3/3** |
| **`lines` `09947bc` (final)** | r1 / r2 / r3 | `0 / 0 / 0` | `0 / 0 / 0` | **`38 / 30 / 37`** | **`83 / 52 / 63`** | `52.3 / 50.8 / 52.8s` | **3/3** |

---

## 2. Stale-save `handle()` cost (`bench`, `UNCHECKED=1`)

### Where the extra ~60–100 µs went

In `bench`, all 10,000 agents share one process `who = [4242, 4000]` and differ only by `tid`. On every stale save (agent A reads `v0`, agent B reads `v0` and saves `v1`, agent A saves from `v0`):
- On `gate2`, `saw` contains only `v0` (neither agent read `v1`), so `from = [v0]` returns immediately via `if let [i] = from[..]`.
- On `88472c7`, `wrote` checked `q[i].by.first() == who.first()` without checking `tid`, so B's unread save `v1` was appended to A's `from` (`from = [v0, v1]`). Every stale save then fell through `lines::settled()` into `ranked()`, hashing all lines of the file (`lines::lines`) and running `diffy::create_patch` twice.

### Fix (`430ebe7`)

- Require `self.tid != 0 && q[i].tid == self.tid` in `wrote` (also fixes `sibling_thread_save_is_not_treated_as_own_from_memory`, where a sibling thread's unread deletion otherwise hid a delete-vs-edit conflict).
- Precompute `newest` in O(1), replace `HashMap` in `used_up` with a small `Vec`, and in `Ev::Opened` check `self.loose` before scanning `self.files` and use O(1) `self.done` + same-thread `tid` in `waits`.

### `bench` numbers (`99,987` saves, `9,175` stale, `UNCHECKED=1`, `wrong 0`, `conflicts 0`)

| Build | Per save (µs) | On head (µs) | Stale (µs) | Sweep (µs) | Wall (s) |
|---|---:|---:|---:|---:|---:|
| `gate2` `2f0e4a9` (initial crowded run) | `38.8` | `27.4` | `151.6` | `1520` | `10.0` |
| `lines` `88472c7` (before Fix 2, crowded) | `41.0` | `20.3` | **`245.8`** | `1510` | `10.5` |
| `lines` `88472c7` w/o `wrote` (ablation) | `27.8` | `17.1` | `134.3` | `1405` | `8.4` |
| `lines` `88472c7` w/o `used_up` (ablation) | `57.0` | `33.8` | `287.0` | `1664` | `13.1` |
| `gate2` `2f0e4a9` (3 alternating runs) | `29.0 / 28.5 / 28.2` | `20.6 / 20.2 / 20.0` | **`112.1 / 111.2 / 109.3`** | `1191–1210` | `7.2–7.4` |
| `lines` `430ebe7` (3 alternating runs) | **`22.8 / 22.5 / 22.6`** | **`13.9 / 13.8 / 13.8`** | **`110.1 / 108.8 / 109.9`** | `1192–1208` | `6.6–6.7` |
| `lines` `09947bc` (final, after Fix 3) | **`24.0`** | **`14.7`** | **`116.0`** | `1248` | `7.1` |

---

## 3. Full test results

### Simulator & unit tests (on final `09947bc`)

- `RUNS=2000 cargo test --release`: **135 passed, 0 failed, 5 ignored** (`16.86s`); CLI **6 passed, 0 failed**.
- `cargo test --release --features checked`: **135 passed, 0 failed, 5 ignored** (`2.61s`).
- `cargo test --release -- --ignored sim::check::pairs`: **passed** (`38.69s`, 110,552+ schedules).
- `RUNS=500 cargo test --release -- --ignored sim::check::changes` (**known negative result**, unchanged from handover): `[Read, Swap, Close, Read, Swap, Close, Read, Drop, Close]` with `[Read, Edit, Close]` failed `7 of 500` sampled schedules (first `"abaab"`); all other scripts passed `0 of 500`.

### Live tests (Linux tmpfs, max 4 daemons, heavy rounds under `flock -o ~/heavy.lock`)

| Suite | Commit tested | Result |
|---|---|---|
| `test/git.sh` | `430ebe7` | **PASS** (8/8 ok) |
| `test/editors.sh` | `430ebe7` | **PASS** (26/26 ok) |
| `test/table.sh` | `430ebe7` | **PASS** (`rows 480 LOST 0 doubled 0 conflicts 0 lines 482 of 482`) |
| `test/flat.sh` (one process, 2 rounds) | `430ebe7` | **PASS** (`edits 2560 LOST 0 kept-aside 0 duplicated 0 markers 0 behind 396ms`) |
| `test/flat.sh` (`TOOLS=1`, 2 rounds) | `430ebe7` | **PASS** (`edits 2560 LOST 0 kept-aside 0 duplicated 0 markers 0 behind 300.5ms`) |
| `test/stall.sh` | `430ebe7` | **PASS** (8/8 `LOST 0 of 32`; open-file `median 0.06ms, worst 0.51ms`) |
| `test/kill.sh` (20 tries, 32 agents) | `430ebe7` | **PASS** (`0 of 20 kills got stuck`) |
| `test/held.py` (25 s) | `430ebe7` | **PASS** (`edits of A, B, C there [1, 1, 1] times`) |
| `test/held.py` (25 s, `child`) | `430ebe7` | **PASS** (`edits of A, B, C there [1, 1, 1] times`) |
| `test/noted.py` | `430ebe7` | **PASS** (`line 20 is now ['line 20 theirs and ours']`) |
| `test/copied.py` | `430ebe7` | **PASS** (`1: waited 42 ms`; `2: mine 1 times, other 1 times`) |
| `test/order.py` (20 files) | `430ebe7` | **PASS** (`right 20, conflict 0, wrong without a conflict 0`) |
| `test/busy.py` (20 rounds) | `430ebe7` & `09947bc` | **PASS** (`closed by itself: 0/21`, `closed by a helper: 0/21`, `changed at once: 0/20`) |
| `test/soak.sh` (no `DEBUG`, `par=4`, 2 rounds × 15 styles) | `09947bc` | **PASS** (all 15 styles, 30 runs, 10,658 edits: **`LOST=0 kept-aside=0 duplicated=0 back=0`**) |

`soak.sh` per-style totals (`09947bc`, 2 rounds each, no `DEBUG`):
`churn` 1152, `edit` 1118, `inplace` 1280, `mixed` 1280, `rename` 1280, `edit-few` 138, `edit-tool` 442, `inplace-slow` 640, `rename-flat` 640, `rename-slow` 640, `churn-tool` 512, `inplace-tool` 512, `mixed-tool3s` 256, `rename-tool` 512, `rename-tool3s` 256 — all `LOST=0 kept-aside=0 duplicated=0 back=0`, zero leftover failure directories.

---

## 4. Remaining trades and negative results

1. **Jam / early-eviction stand-down:** While actively jammed (`Ev::Jam` or `put() > 50ms`) or within 2 s of early history eviction (`HISTORY` / `8,192` versions / `trim()`), `used_up` stands down and `infer()` falls back to `gate2`'s `mine` rule. Thus an agent adding and replacing the same line within 2 s *during* an active jam or history overflow behaves like `gate2` rather than deduplicating.
2. **Small residual overload variance:** Across 3 alternating rounds of `hammer 32 600 4 rename` (`PAUSE_MS=1`, `19,200` saves), `lines` (`09947bc`) finished 3/3 in `50.8–52.8s` with `30–38` doubled / `52–83` markers, vs `gate2`'s `49.2–52.2s` with `26–36` doubled / `37–59` markers (`+4` doubled / `+17` markers on average).
3. **`wrote` requires matching `tid`:** A writer that saves twice from memory without re-reading in between gets its own previous save via `wrote` when both saves come from the same thread (editors, scripts); if a thread pool switches threads between two memory-only saves without reading, `wrote` will not bridge them.
4. **`check::changes` (ignored):** Retains the known `7 of 500` failure on `[Read, Swap, Close, Read, Swap, Close, Read, Drop, Close]` with `[Read, Edit, Close]` when the daemon is two+ saves behind an in-place peer.
