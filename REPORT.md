# `joined` (`scale3` + `memory3`) Report

## Overview

Branch `joined` merges `memory3` (`e494210`, approved) onto `scale3` (`dac689c`), cherry-picks the approved `sync_changed` UTF-8 boundary fix (`8fde5fb` from `hot-file`), fixes `Rc<Hist>` retention leaks in `old` and `stamp_ver` via `Weak<Hist>`, restores compact `At` timestamps inside `Read` and `Version.used` with zero-allocation single-entry inline storage, and builds `stamp_ver` / `Hist::by_pid` lazily per file only once a file's history exceeds 24 versions.

Commit stack on `joined` (code frozen at `79a2531`):

1. `61713b7` — Join `memory3` (`e494210`) onto `scale3` (`dac689c`)
2. `007eb3c` — Cherry-pick `8fde5fb`: fix UTF-8 boundary panic in `lines::sync_changed` prefix cut
3. `2287384` — Add multi-byte UTF-8 (`é ©`, `日 本`, `→ 👍`) to `sim::packed` random day tests
4. `01a489c` — Use `Weak<Hist>` in `old` and `stamp_ver` so deleted and settled histories reclaim
5. `fa1f1da` — Only walk `by_pid` in `SWARM_COUNT` on 30 s weigh sweeps
6. `62294ee` — Use `At` in `Read` / `Version.used` and inline single-entry `Reads::One` and `Few<(Line, At)>`
7. `79a2531` — Build `by_pid` and `stamp_ver` lazily per file past 24 versions (`INDEX_AT = 24`, `UNINDEX_AT = 8`)

## Merge Seams & Safety Invariants

### Where `scale3` and `memory3` met
- **`Stamp`:** Uses `memory3`'s 24-byte 3-tuple `(ino, mtime_ns, size)` across `reads`, `old`, `done`, `stamp_ver`, `Version.stamps`, and `Loose`.
- **`Version` / `Hist`:** Combines `memory3`'s compact `Version` (`text: Text`, `len`, `count`, `ends`, `upto: u32`, `Few<Stamp>`, `At` timestamps) and `Hist.warm` with `scale3`'s `Hist.trimmed`, `Hist.path`, `Hist.by_pid`, and `Version.used`. `Few::empty()` supports `scale3`'s unpublished deferred versions (`stamp == (0, 0, 0)`) with zero heap allocation, and `Few::push` returns any evicted stamp (at cap 64) for `unindex_stamp`.
- **Preserved sibling seams:** `three()`, `lines::add_line()`, and `ranked()` (ordered early-break loop) stay structurally identical to `scale3` so `hot-file` merges cleanly on top. `BigReads` / `PidSlots` stay intact (with `Reads::One(Read)` added inline for the 1-reader case).
- **Unreadable text safety (never treated as identical or no-change):**
  - `Core::sweep_staging`: only unpacks tree heads whose `v.len` matches a leftover candidate file's size, calls `read_text(q, q.len() - 1, &mut None)`, and omits any `None` head from `tree_bodies` so an unreadable head can never match and delete a leftover staging file.
  - `Core::put_disk`: reads the head via `read_text`; if unreadable, falls back to writing `body` (never skips writing, never writes empty text) and never marks an unreadable version as `published`.
  - `Core::merge`: uses `enum HeadCheck` (no magic sentinel); an unreadable head routes through `mend(&p)` rather than `Unchanged`.
  - `Core::homeless`, `Core::bring`, and `Ev::Moved` (`closed_at_from`, `rejoined`, `repeated`, `known`): all go through `mend()` or `read_text()`, falling back to `save()` instead of writing empty or stale text.
  - Verified by unit test `daemon::unreadable_head_never_deletes_leftover_or_skips_put`.
- **`set_aside` and `by_pid`:** Backup copies receive their own `Hist` (`warm = false`, `index = Disabled`) so `warm` and `path` never alias, while the original file keeps its own `Hist` and `by_pid` eligibility.
- **`Weak<Hist>` reclamation (`01a489c`):** Both `Core.old` and `StampOwners` in `Core.stamp_ver` hold `Weak<Hist>` and retain entries while `strong_count() > 0` (`Weak::ptr_eq` for removal, `upgrade()` in `note_read`/`point`/`Ev::Opened`/`Ev::Closed`), preventing deleted or `settle()`-absorbed histories from pinning each other alive and draining the `MEMORY_MB` budget. Verified by `daemon::weak_indexes_reclaim_deleted_and_settled_hists` (1,000 deleted files, hot promoted + demoted + deleted files, 1 retired version, `settle` rejoined, and deleted files returning within the 10 s grace window and within 10 minutes).
- **UTF-8 byte-slicing audit of `memory3`:** Audited `src/pack.rs` (`delta`, `apply`, `sum`, `Spill`, `Slot`, `Head`, `DeltaCell`), `src/lz4.rs`, `count_newlines`, `read_text`, `mend`, and `lines::common`/`lines::sum`. Every byte-index operation works on `&[u8]` (never slicing `&str` by byte offset), converting back with `String::from_utf8`. Added multi-byte UTF-8 pairs with shared leading/trailing bytes (`é ©`, `è ©`, `日 本`, `→ 👍`, `→ 👌`) to `pack::every_text_comes_back` and `sim::packed::day`.
- **Lazy per-file `by_pid` / `stamp_ver` (`79a2531`):** `Hist::by_pid` is boxed in `Option<Box<FastMap<i32, VidList>>>` (`IndexState::Lazy` initially). Only files whose history exceeds `INDEX_AT = 24` versions promote to `Active` (indexing existing versions and their reads); `trim()` demotes back to `Lazy` (freeing the map and unindexing its stamps) once `q.len() <= UNINDEX_AT = 8`.

## Correctness Suite (`79a2531`)

All builds (`cargo build --release`, `cargo build --release --features checked`, and `cargo test --release --no-run`) compile with **0 warnings** and **0 new dependencies**.

| Check | Result (`79a2531`) |
|---|---|
| `RUNS=2000 cargo test --release` (unit + sim + packed UTF-8) | **183 passed, 0 failed** (7 ignored benches/pairs) |
| `cargo test --release --test cli` | **6 passed, 0 failed** |
| `cargo test --release pairs -- --ignored` | **174,552 schedules, 0 failed** |
| `test/git.sh` | **8/8 ok** |
| `test/editors.sh` | **26/26 ok** |
| `test/table.sh` (3 rounds) | **3/3 ok** (`480 rows, 0 LOST, 0 doubled, 0 conflicts, 482/482 lines`) |
| `test/copied.py` | **ok** (`next writer waited 41 ms`, `mine 1, other 1`) |
| `test/busy.py` | **3/3 ok** (`0/11`, `0/11`, `0/10` wrong version) |
| `test/held.py` (normal + `25 child`) | **2/2 ok** (`edits of A, B, C there [1, 1, 1]`) |
| `test/noted.py` | **ok** (`line 20 theirs and ours`) |
| `test/order.py` | **ok** (`20/20 right, 0 conflict, 0 wrong`) |
| `test/leftover.py` | **ok** (`displaced`, `found`, `found_new`, `log_has_LEFTOVER=True`) |
| `test/soak.sh` (all 15 styles, 1 round, par=2) | **15/15 ok** (`5,091 edits, 0 LOST, 0 kept-aside, 0 duplicated, 0 back`) |
| `--features checked` under load: `table.sh` (hot file, `by_pid` active) | **ok** (`480 rows, 0 LOST, 0 doubled, 0 conflicts, 0 CHECK differs`) |
| `--features checked` under load: `endure 1000 4000 1 2` | **ok** (`29,764 edits, 0 LOST, 0 doubled, 0 wrong`, `CHECKS` 24,457 candidates / 24,856 undo / 30,000 bytes, **0 `CHECK` differs**) |

## Benchmarks (12-core btrfs machine, alternating single-build holds)

### 1. `handle()` & Total CPU (`sim::bench::bench`, 100,000 saves, `UNCHECKED=1`)

#### Before vs after `Weak<Hist>` (`2287384` vs `01a489c`, alternating)
| Build | `handle()` / save | Wall | Total CPU (`user` / `sys`) |
|---|---|---|---|
| `joined` pre-`Weak` (`2287384`) | `20.1–21.0 µs` | `6.3–6.8 s` | `6.74–7.19 s` (`4.23–4.62` / `2.51–2.56`) |
| `joined` post-`Weak` (`01a489c`) | `19.0–23.4 µs` (`19.2 µs` quiet) | `6.1–7.6 s` | `6.46–8.08 s` (`4.04–5.26` / `2.37–2.82`) |

`Weak<Hist>` (`Rc::downgrade` / `Weak::upgrade`, single-threaded non-atomic) adds no measurable overhead to `handle()`.

#### Final comparison: `scale3` (`dac689c`) vs `memory3` (`e494210`) vs `joined` (`79a2531`)
| Workload | Build | `handle()` / save (head / stale) | Sweeps | Wall | Total CPU (`user` / `sys`) |
|---|---|---|---|---|---|
| Default (2 alternating cycles) | `scale3` (`dac689c`) | `16.5–16.6 µs` (`13.8–13.9` / `43.3–43.4`) | `1,728–1,731 µs` | `6.1 s` | `6.31–6.32 s` (`3.64–3.67` / `2.64–2.68`) |
| Default (2 alternating cycles) | `memory3` (`e494210`) | `30.2–30.5 µs` (`22.3–22.4` / `108.4–110.1`) | `1,583–1,586 µs` | `7.1–7.2 s` | `7.49–7.53 s` (`5.00` / `2.49–2.53`) |
| Default (2 alternating cycles) | **`joined` (`79a2531`)** | **`18.5–19.0 µs`** (`15.8–16.3` / `45.0–45.7`) | `1,782–1,804 µs` | **`6.0–6.1 s`** | **`6.36–6.45 s`** (`4.03–4.09` / `2.33–2.36`) |
| `TOOLS=1` | `scale3` (`dac689c`) | `16.0 µs` (`13.2` / `43.2`) | `1,990 µs` | `6.1 s` | `6.33 s` (`3.68` / `2.65`) |
| `TOOLS=1` | `memory3` (`e494210`) | `30.2 µs` (`22.3` / `108.7`) | `1,586 µs` | `7.2 s` | `7.55 s` (`5.08` / `2.47`) |
| `TOOLS=1` | **`joined` (`79a2531`)** | **`18.6 µs`** (`15.9` / `45.0`) | `1,908 µs` | **`6.0 s`** | **`6.39 s`** (`4.07` / `2.31`) |

`joined` (`79a2531`) is **38–39% faster** in `handle()` and uses **15% less total CPU** than `memory3`, matching `scale3`'s wall time (`6.0–6.1 s`) and within `0.05–0.13 s` of `scale3`'s total CPU on both default and `TOOLS=1`.

### 2. Two-Minute `endure 10000 40000 2 15` (Whole-Cgroup v2, Alternating Single-Build Holds)

| Build | Idle RSS / cg (40k files) | End RSS (HWM) | End cg (cg_peak) | Anon / Kern | `stamp_ver` / `by_pid` | Spill | Total CPU (`merge` / `"old"`) | Edits / Lost / Doubled / Wrong |
|---|---|---|---|---|---|---|---|---|
| `scale3` (`dac689c`, 3 runs) | `260.7–260.9 M` / `261.2–262.4 M` | `744.0–744.4 M` (`745.2–745.7 M`) | `750.9–751.2 M` (`774.8–775.1 M`) | `740.6–741.0 M` / `8.5 M` | eager | — | `20.46–22.00 s` (`5.34–5.83` / —) | `76,593–76,728` / `0` / `0` / `0` |
| `memory3` (`e494210`, 3 runs) | `60.4–60.5 M` / `61.1–62.2 M` | `157.3–157.4 M` (`164.3–164.6 M`) | `170.9–171.3 M` (`201.2–201.6 M`) | `154.1–154.2 M` / `15.3 M` | none | `0.0 M` | `21.86–23.59 s` (`6.16–6.68` / `0.89–0.97`) | `76,564–76,565` / `0` / `0` / `0` |
| `joined` initial (`01a489c`, 2 runs) | `67.4 M` / `68.1–68.3 M` | `222.2–222.4 M` (`226.3–226.6 M`) | `227.6–228.0 M` (`255.4–255.9 M`) | `218.7–218.9 M` / `7.5 M` | `14.0 M` / `19.8 M` | `0.0 M` | `23.27–23.36 s` (`7.68–7.76`* / `0.90`) | `76,549–76,595` / `0` / `0` / `0` |
| `joined` + `Reads::One`/`At` (`62294ee`, 2 runs) | `68.0–68.1 M` / `68.7–69.8 M` | `207.0–207.1 M` (`215.0–215.3 M`) | `213.1–213.2 M` (`244.1–244.2 M`) | `203.5–203.6 M` / `7.4–7.5 M` | `14.0 M` / `19.8 M` | `0.0 M` | `22.72–23.56 s` (`6.91–7.13` / `0.89–0.92`) | `76,555–76,580` / `0` / `0` / `0` |
| **`joined` + lazy `by_pid` (`79a2531`, 2 runs)** | **`63.2–63.3 M` / `63.9–64.9 M`** | **`165.1 M`** (`173.1–173.3 M`) | **`170.3–170.6 M`** (`202.0–202.5 M`) | `161.6 M` / `7.3 M` | **`0.0 M` / `0.0 M`** | **`0.0 M`** | **`21.89–21.92 s`** (`6.20–6.26` / `0.89`) | **`76,591–76,598` / `0` / `0` / `0`** |

*\*`01a489c` walked `by_pid` every second under `SWARM_COUNT=1` (fixed in `fa1f1da`; without `SWARM_COUNT`, `fa1f1da` merge CPU was `5.95 s`, total `21.87 s`).*

At 2 minutes, `79a2531` matches `memory3` in whole-cgroup memory (`170.3–170.6 MB` vs `171.3 MB`) and total CPU (`21.89–21.92 s` vs `21.86 s`, merge thread `6.20–6.26 s` vs `6.16 s`), while cutting whole-cgroup memory by **4.4×** (`-580 MB`) compared to `scale3` (`751.0 MB`).

### 3. 25-Minute Steady State (`endure 10000 40000 25 15`, Whole-Cgroup v2)

| Build | Steady RSS (min 12–25) | HWM RSS | Steady cg (peak / end) | `stamp_ver` / `by_pid` | Spill (reads) | Total CPU (`merge` / `"old"`) | Edits / Lost / Doubled / Wrong |
|---|---|---|---|---|---|---|---|
| `gate2` (`2f0e4a9`, ref) | `1,233 M` | `1,246 M` | `1,281 M` (`1,288 M` / `1,245 M`) | — | — | `245.8 s` (`76.8` / —) | `996,390` / `0` / `0` / `0` |
| `memory3` (`e494210`, ref) | `385–387 M` | `417.8 M` | `427–436 M` (`460.7 M` / `413.0 M`) | none | `0.0 M` (`0`) | `262.1 s` (`78.6` / `12.7`) | `996,393` / `0` / `0` / `0` |
| `joined` pre-compact (`fa1f1da`) | `614–626 M` | `632.8 M` | `641–655 M` (`663.9 M` / `633.0 M`) | `53.7 M` / `46.2 M` | `0.0 M` (`0`) | `263.2 s` (`86.4` / `12.4`) | `996,395` / `0` / `0` / `0` |
| **`joined` frozen (`79a2531`)** | **`433–436 M`** | **`467.6 M`** | **`460–464 M`** (`498.2 M` / **`440.2 M`**) | **`0.0 M` / `0.0 M`** | **`0.0 M` (`0`)** | **`253.9 s`** (**`77.8` / `12.0`**) | **`996,382` / `0` / `0` / `0`** |

On `fa1f1da`, the `+238 MB` steady-state RSS above `memory3` broke down into `53.7 MB` (`stamp_ver`, 488,411 entries) + `46.2 MB` (`by_pid`, 289,993 entries) + `~138 MB` (`Reads::Small(Vec<Read>)` heap allocations with 56 B `Instant` `Read` + `Version.used: Vec<(Line, Instant)>`).

With `62294ee` (`At` + inline `Reads::One` / `Few<(Line, At)>`) and `79a2531` (lazy per-file `by_pid`/`stamp_ver`), steady-state RSS on `joined` drops by **`-190 MB`** (`614–626 MB` → **`433–436 MB`**, flat from minute 12 through minute 25 with `0` drift), whole-cgroup memory drops by **`-191 MB`** (`641–655 MB` → **`460–464 MB`**, `440.2 MB` at end, only `+27 MB` above `memory3` and **`2.8×` smaller than `gate2`**), `stamp_ver` and `by_pid` stay at **`0 KB`**, spill stays at **`0.0 MB` (`0` reads)**, and total CPU drops by **`-9.3 s`** to **`253.9 s`** (faster than `memory3`'s `262.1 s`, with merge-thread CPU `77.8 s` vs `memory3` `78.6 s` and `gate2` `76.8 s`).

#### Minute-by-minute steady-state profile (`79a2531`, `endure 10000 40000 25 15`, adopt `1.06 s`)

| Min | RSS | HWM | Cgroup | Cgroup peak | Anon | Kern / Slab | Spill | CPU |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 0 | `63.2 M` | `63.2 M` | `63.9 M` | `63.9 M` | `59.7 M` | `3.1 / 2.9 M` | `0.0 M` | `1.2 s` |
| 2 | `155.3 M` | `155.3 M` | `180.5 M` | `180.5 M` | `151.8 M` | `26.9 / 26.4 M` | `0.0 M` | `19.1 s` |
| 5 | `269.7 M` | `269.7 M` | `295.2 M` | `295.7 M` | `266.1 M` | `27.5 / 26.8 M` | `0.0 M` | `48.6 s` |
| 10 | `372.0 M` | `372.0 M` | `398.9 M` | `399.6 M` | `368.5 M` | `28.4 / 27.5 M` | `0.0 M` | `97.9 s` |
| 12 | `434.5 M` | `467.6 M` | `461.6 M` | `498.2 M` | `431.0 M` | `28.8 / 27.7 M` | `0.0 M` | `118.2 s` |
| 15 | `433.5 M` | `467.6 M` | `461.1 M` | `498.2 M` | `430.0 M` | `29.3 / 28.2 M` | `0.0 M` | `149.1 s` |
| 20 | `434.4 M` | `467.6 M` | `462.2 M` | `498.2 M` | `430.8 M` | `30.0 / 29.0 M` | `0.0 M` | `200.1 s` |
| 25 | `435.1 M` | `467.6 M` | `460.7 M` | `498.2 M` | `431.6 M` | `27.2 / 26.2 M` | `0.0 M` | `252.2 s` |
| end | `434.1 M` | `467.6 M` | `440.2 M` | `498.2 M` | `430.5 M` | `8.0 / 6.9 M` | `0.0 M` | `253.9 s` |

Per-thread CPU at end of 25 minutes: `gate` `154.24 s` (`57.55` user / `96.69` sys), merge thread `77.81 s` (`61.37` / `16.44`), `old` `12.03 s` (`11.74` / `0.29`), `names` `9.83 s` (`4.01` / `5.82`), `unlink` `0.00 s`. Final check: `996,382` edits, `0` LOST, `0` doubled, `0` conflicts, `0` of `40,000` last edits missing or doubled (settled after `3 s`).

## Merge Impact Audit: `joined` (`79a2531`) onto Hardening (`7e0477c`)

Read-only `git merge-tree --write-tree 7e0477c 79a2531` against common ancestor `3eac01a` (no merge performed):

### Touched & Conflicting Files
- **Clean auto-merges / disjoint files (25 files):**
  - Hardening-only: `Cargo.toml` (`chaos` feature), `test/answered.py`, `test/chaos.sh`, `test/pool.sh`, `test/stall_repro.py`, `test/switch.sh`.
  - `joined`-only: `src/lz4.rs`, `src/pack.rs`, `src/layout.rs`, `src/lines.rs`, `src/sim/check.rs`, `src/sim/packed.rs`, `test/idle.sh`, `test/kill_forensic.py`, `test/leftover.py`, `test/scale.sh`, `test/stuck.py`, `test/busy.py`, `test/soak.sh`, `docs/DESIGN.md`, `README.md`, `CHANGELOG.md`, `REPORT.md`.
  - Clean auto-merge: `src/sim/bench.rs`.
- **Conflicting files (4 files, 36 hunks total):**
  1. `src/main.rs` (**2 hunks**): CLI dispatch & doc comment — hardening adds optional `[claude]` style to `endure`; `joined` adds `agent`, `scale`, `idle-cost`, `scale-tool`, `again`, `step`, `one`. Mechanical union.
  2. `src/load.rs` (**8 hunks**): `IoPools` / `POOL=1` / `POOL=all` / `claude` style / `GONE` + split `missing`/`doubled` reporting in `hammer` and `endure` vs `joined`'s `agent`, `edit` style (`back=` counter), and `TOOLS=1` in `endure`. Mechanical union (keep both `POOL`/`claude` and `TOOLS`/`edit`).
  3. `src/sim.rs` (**2 hunks**): `Sim::close_as` constructs `Ev::Closed` (hardening adds `mode: CloseMode, reclosed: bool, write_only: bool`) and both branches append tests at the bottom of `src/sim.rs`. Mechanical union (also add the 3 `Ev::Closed` fields in `src/sim/bench.rs`, `src/sim/packed.rs`, and `src/daemon.rs` unit tests).
  4. `src/daemon.rs` (**24 hunks**): split cleanly into two zones — `gate()` (hunks 1–13, 24) and `Core` (hunks 14–23).

### Critical Semantic Seams in `src/daemon.rs` (Beyond Textual Conflicts)

1. **`Core::remember_snapshot()` + reverse-delta chains (MUST HANDLE — prevents silent corruption):**
   - Hardening's `remember_snapshot` inserts an unpublished `Version` (`snapshot: true`) at `pos = q.len() - 1` (directly behind `head`, shifting `head` from `pos` to `pos + 1`).
   - In `joined`, `q[pos - 1]` may be a `Text::Delta` whose reverse delta is anchored on `q[pos]` (`head`). Shifting `head` to `pos + 1` and placing the snapshot at `pos` would make `read_text(q, pos - 1)` apply `q[pos - 1]`'s delta against the **snapshot** instead of `head`, corrupting `q[pos - 1]`.
   - **Fix on merge:** Before `q.insert(pos, snap)`, if `pos > 0 && matches!(q[pos - 1].text, Text::Delta(..))`, unpack `q[pos - 1]` via `read_text(q, pos - 1, &mut None)` and replace it with `Text::Plain(b)` (and mark `p` warm so `trim()` packs both `q[pos - 1]` and `snap` cleanly against their new neighbors).
2. **`Core::remember_snapshot()` + `Hist::by_pid` deque `id`-order invariant (MUST HANDLE):**
   - `remember_snapshot` allocates a new `id` (`self.ids += 1 > head.id`) and inserts it *behind* `head`, breaking the strictly ascending `id` invariant required by `q.binary_search_by_key(&vid, |x| x.id)` in `by_pid_seen`.
   - **Fix on merge:** Inside `remember_snapshot`, unindex `q` from `self.stamp_ver` and call `late.clear_index(IndexState::Disabled)` (same 2 lines as `settle()` / `homeless()`).
3. **`Core::remember_snapshot()` `upto` arithmetic and compact `Version` fields:**
   - Replace `usize` `q[pos].upto.wrapping_sub(q[pos].body.len())` with `u32` `q[pos].upto.wrapping_sub(q[pos].len)`, populate `len`, `count: count_newlines(...)`, `ends`, `text: Text::Plain(body)`, `stamps: Few::One([stamp])`, `used: Few::empty()`, `snapshot: true`, and `#[cfg(test)] plain` (guarded by `checked()`), and mark `p` warm.
4. **`Core::merge_guarded()` + `read_text`/`mend`, `Few::push`, and `pending_puts`:**
   - Hardening's `merge_guarded` reads `self.files[&p].back().unwrap().body` directly; must receive the unpacked `head` from `merge()` (via `read_text`/`mend`), never `v.body`.
   - Its unchanged-head stamp push (`v.stamps.push(stamp)`) must use `Few::push(stamp, 64)` + `unindex_stamp`/`index_stamp` (when `hist.is_active()`).
   - `put()` inside `merge_guarded` clears `pending_puts`/`retry_puts` via `put_disk(..., None, 0)`.
5. **`Core::infer()` `snapshot` exclusion + "nothing of its own to undo" rule:**
   - Keep hardening's `!q[i].snapshot` guards in `undone` and fallback `from`, `q[i].snapshot` in `self.opened` append check, and `ebe24ae`'s guard (`own && saw.iter().any(...) && !(i + 1..=head).any(...)`), routing every `q[i].body` through `body(q, i)` / `read_text`.
6. **`Ev::Closed` (`mode`, `reclosed`, `write_only`) + `Reads::close_one`:**
   - Extend `Reads::close_one(&mut self, who: &Line, write_only: bool)` across `One`, `Small`, and `Big` so `write_only` decrements `x.4` (`again` count) and `reclosed` skips `close_one`.
7. **`Stamp` 3-tuple vs 4-tuple:**
   - Hardening uses 4-tuple `Stamp` (`stamp.3` for size in `gate()` mixed-read notification and `[stamp.0, stamp.1, stamp.2, stamp.3]` in `remember_snapshot` trace); update those sites to `joined`'s 3-tuple `Stamp` (`stamp.2` for size, `div_euclid`/`rem_euclid` for trace).
8. **`gate()` (`Swapped`, `OwedWrites`, `PeerWrites`, `inode_gen`, `take_before_admit`, `chaos`) + `Load` backpressure:**
   - Take hardening's `gate()` wholesale, re-attaching `joined`'s `Load` backpressure (`late` queue + `load.line()`) cleanly, and have `Core::put_disk` call `self.swapped.note(s.0)` on `RENAME_EXCHANGE` so hardening's `PeerWrites` tracks merged inodes. Keep `Core::run`'s `unlink` thread, `handle_batch`, `QUIET` sweep, and `SWARM_PROFILE`.

### Tests Covering Those Seams
- **Snapshots + guarded merges + packing:** `sim::shared_close_merges_when_sound_and_keeps_aside_when_not` (and all other snapshot tests in `7e0477c`'s `src/sim.rs`) + `test/answered.py` — **plus** add a dedicated sim test calling `remember_snapshot` on a packed history whose `q[pos - 1]` is a `Text::Delta` and whose `by_pid` is `Active`, verifying `Core::check()`, `infer`, and `by_pid` cross-checks pass!
- **`OwedWrites` / `PeerWrites` / `Swapped` / `inode_gen` / `chaos`:** `daemon::*` `OwedWrites` unit tests, `test/answered.py`, `test/chaos.sh` (`--features chaos`), `test/pool.sh`, `test/stall_repro.py`, `test/switch.sh`.
- **Packing, `Weak<Hist>`, lazy `by_pid`, unreadable heads, leftovers:** `sim::packed::*`, `daemon::unreadable_head_never_deletes_leftover_or_skips_put`, `daemon::weak_indexes_reclaim_deleted_and_settled_hists`, `daemon::big_reads_matches_linear_list_across_promotion_and_eviction`, `test/leftover.py`, `test/soak.sh` (all 15 styles), `pairs` (174,552 schedules), and `--features checked` under load (`table.sh` + `endure`).
