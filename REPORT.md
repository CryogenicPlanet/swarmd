# Review of `fixes` (`a3f115d`..`442b177`): Gate Rules, 40k-File Late-Close Cost, and Both Caveats

Branch: `review-fixes` (branched from `fixes` at `a3f115d`, with `442b177` merged in).

Every fix below is backed by a live reproducer or unit test that failed on unmodified `fixes` (`a3f115d`) or on the live suite before the fix, one commit per bug (10 commits total, plus the merge of `442b177`).

---

## Summary of Commits

| Commit | Area | Bug / Issue | Proof |
|---|---|---|---|
| `079ee6d` | Part 1 (`dcfc822` + `558adc7`) | Long-open readers moved from `inside` to `kept` were dropped from `mixed` and skipped by `mix()`, causing conflict markers when they later read and edited a peer's in-place save | Live 15.5 s `noted` reproducer: conflict markers before -> clean merge after |
| `ec745cb` | Part 1 (`dcfc822` + `8a8dfb8`) | `on-behalf` / `had` / `has_writer` ignored `kept` writers (slurping 0 bytes during a >10 s write), `had` missed reparented children whose taken parent had exited (`who.len() == 1`), and `open_files` matched `O_RDONLY` fds for `somebody is writing` | Live >15.5 s truncated writer + child exit (conflict markers before -> guarded after); live exited-parent reparenting (`had it already` missed before -> fires after); unit test in `a_copy_of_an_open_file_is_closed_last` |
| `9f86091` | Part 1 (`5f5f3a7` + `8a8dfb8`) | `heir()` gave up whenever `let_in` had >1 thread even if only one was an ancestor of the closer: doubled lines after a jam with an `O_RDONLY` reader present, or threw away the save completely via `somebody is writing` with a resting `O_RDWR` holder | Live `busy` + `O_RDONLY` reader + jam (3/5 rounds doubled up to 6 copies before -> 0/5 after); live resting `O_RDWR` holder + busy writer + helper (`EDIT_B` lost before -> preserved after); unit tests in `a_copy_closed_while_its_owner_is_busy` |
| `f0a43a4` | Part 1 (`f0c2471`) | `settle()` called `old.remove(s)` unconditionally before re-retiring `q`, silently dropping another hard-linked file's `old` stamp without setting `lost = true` | Unit test `sim::settle_does_not_drop_another_files_old_stamp` (panicked on debug / lost peer edit before -> passes after) |
| `d341ade` | Part 2 (40k-file late-close scan) | Unlinked temp-file closes scanned every version of every file in `Core.files` for `opened`, burning ~2.2 ms of `Core` CPU per unlinked temp file with 40,000 watched files | 40,000-file / 500 unlinked temp-file benchmark: `Core` CPU `1,100 ms` -> `30.0 ms` (36.7x faster); client time `89.8 ms` -> `65.3 ms` |
| `974e1d7` | Part 3 (Caveat 1: `lines.clear()`) | Clearing `lines` at >20,000 threads caused `mix()`, `at_rest()`, `main_of()`, `on-behalf`, and `doubt`/`taken` to lose live holders' lineages | Live 20,100-thread `flood` + `noted` reproducer: conflict markers before -> clean merge after |
| `2cf9f9e` | Part 3 (Caveat 2: `doubt`/`taken`) | `doubt`/`taken` always attributed a taken save to `v.last()`, so an independent reader that opened after the write (with `x.2 == now`) stole attribution and lost a concurrent peer edit | Live double-forked Reader B reproducer: peer edit `EDIT_X` permanently lost before -> both `EDIT_A` and `EDIT_X` preserved after |
| `cf8642d` | Part 1 follow-up (`heir()`) | When an outer ancestor held the file open at rest while a child wrote, forked a helper, closed its fd, and spun on CPU, `heir()` saw two ancestors in `let_in` and gave up before checking which process still held the file | Live reproducer (parent holds `O_RDWR`, child writes + spins + helper): `EDIT_B` lost via `somebody is writing` before -> `on-behalf` + both edits preserved after; unit tests in `a_copy_closed_while_its_owner_is_busy` |
| `ceca04d` | Part 1 + `442b177` (`on-behalf`) | `left(&probe).iter().rposition(\|&l\| l)` ignored ancestry, so any dead entry lingering in `inside` (after group rotation) or in `kept` for `HANDED` (600 s) hijacked a live helper's close away from `heir()` or `somebody is writing` | Caught live in 5-round jam test (`on-behalf` misattributed round 5's helper to round 4's exited writer) -> all 5/5 rounds attributed to exact parent after |
| `b9e3914` | Part 1 follow-up (`FAN_OPEN_PERM` + `doubt`) | After `patience` (500 ms), `FAN_OPEN_PERM` marked an `inside` holder `at_rest` (`x.5 = true`) without checking whether the file stamp had changed (`x.2 != now`), letting a subsequent `O_TRUNC` opener bypass `parked`/`doubt` and wipe an unrecorded save | Caught live when `P1` wrote, handed fd to `C1`, and exited >0.6 s before `P2` opened `O_TRUNC`: `P2` wiped `EDIT_P1` and `C1`'s close slurped 0 bytes (conflict markers) -> `taken` + `had it already` preserve both edits after |

---

## Part 1: Attacking the Two Rule Changes and the Gate Commits

### 1.1 `dcfc822` (`kept`) + `558adc7` (`mixed`) — `079ee6d`
- **What broke:** When a reader held a file open longer than `LONGEST` (10 s), `expire()` moved it from `inside` to `kept`. The 5-second sweep ran `mixed.retain(|ino, _| inside.contains_key(ino))`, dropping its inode from `mixed`, and none of the `mix()` calls read `kept`. When another process then edited the file in-place, the reader was never sent `Ev::Opened` for the new stamp; reading through its open handle and saving produced conflict markers (`<<<<<<< saved first ... line 20 theirs ... ======= ... line 20 theirs and ours`).
- **Live proof (on `a3f115d`):** 15.5 s variant of `test/noted.py` -> reproduced conflict markers deterministically.
- **Fix:** Include `kept` entries in `mix()`, retain `mixed` entries while either `inside` or `kept` holds the inode, and call `mix()` whenever admitting a writer alongside holders in `kept`.

### 1.2 `dcfc822` (`kept`) + `8a8dfb8` (`has_writer` & `had`) — `ec745cb`
- **What broke (three related issues):**
  1. When an active writer held a truncated file open past 10 s and moved from `inside` to `kept`, `inside.contains_key(&ino)` became false. If another process's child then closed an inherited writable fd on that inode, neither `had` nor the `has_writer` guard ran; `gate()` slurped 0 bytes (`empty ... inside None`) and garbled the entire file with conflict markers.
  2. When a taken parent exited before its child closed the inherited fd, Linux reparented the child to PID 1 (`who` became `[child_pid]`, `who.len() == 1`), so the new descendant check `who.contains(&x.1)` in `had` failed to match.
  3. `open_files()` returned `HashSet<u64>` without distinguishing open modes, so a process holding only an `O_RDONLY` fd satisfied `open_files(x.1).contains(&ino)` inside the `has_writer` (`somebody is writing`) guard.
- **Live proof (on `a3f115d`):**
  - Writer `P3` opened `f` with `O_RDWR | O_TRUNC`, held it >15.5 s so `P3` moved to `kept`, while `P1`'s child `C1` closed its inherited fd -> `gate()` slurped 0 bytes and produced conflict markers across the whole file.
  - Parent `P1` wrote, passed fd to `C1`, and exited; after `P1` was taken, `C1` closed -> `had it already` failed to fire because `C1` had been reparented to PID 1.
- **Fix:** Check `inside.contains_key(&ino) || kept.contains_key(&ino)` and include `kept` in `all` for `on-behalf`/`had`/`has_writer`; recognize reparented children in `had` (`who.len() == 1` and `/proc/{x.1}` gone); parse octal `flags:` in `/proc/{pid}/fdinfo/*` so `open_files()` returns `Option<HashMap<u64, bool>>` (`flags & 3 != 0`) and `somebody is writing` requires a writable fd.

### 1.3 `5f5f3a7` (`heir()`) + `8a8dfb8` (`has_writer`) — `9f86091` & `cf8642d`
- **What broke:**
  1. `heir()` required `let_in.iter().all(|x| x.0 == tid)`, giving up whenever any other thread had the file open — even an unrelated `O_RDONLY` reader. Under a jam, a busy writer's helper close went uncredited to the writer and doubled lines (reproduced live: 3 of 5 rounds doubled `mine`, up to 6 copies). With a resting `O_RDWR` holder present, the uncredited close fell through to `somebody is writing` and threw away `EDIT_B` completely.
  2. Even after filtering `let_in` to ancestors of `closer` (`9f86091`), if an outer ancestor (such as a parent shell/orchestrator) held `f` open `O_RDWR` at rest while its child wrote `EDIT_B`, forked a helper, closed its own fd, and spun on CPU, both ancestors appeared in `closer[1..]`. `heir()` gave up before checking `open(main)` and again lost `EDIT_B` via `somebody is writing`.
- **Fix:** Filter `let_in` to ancestors of `closer` (`9f86091`) and exclude ancestors whose process still holds the file open (`open(x.1) == Some(true)`) (`cf8642d`), while still returning `None` if two ancestors both left or if an ancestor cannot be inspected.

### 1.4 `on-behalf` `left(&probe)` + `442b177` (`HANDED = 600s`) — `ceca04d`
- **What broke:** In `on-behalf`, `left(&probe).iter().rposition(|&l| l)` matched any exited entry in `inside` or `kept` without checking ancestry. When a dead entry remained in `inside` (observed live after group rotation in the 5-round jam test: round 5's helper was misattributed to round 4's exited writer) or lingered in `kept` for `HANDED` (600 s, added in `442b177`), it hijacked `on-behalf` away from `heir()` and away from `had` / `somebody is writing`.
- **Fix:** Match confirmed kin (`who.contains(&main)`) via `left()` first, then `heir()`, and only fall back to non-kin `left()` entries when `!had` and the closer is gone, has a truncated lineage (`who.len() >= 8`), or has no kin in `all` and the candidate process has exited.

### 1.5 `FAN_OPEN_PERM` skipping `parked`/`doubt` on changed files — `b9e3914`
- **What broke:** When `P1` wrote `EDIT_P1`, handed its fd to child `C1`, closed its fd, and exited or went idle for >`patience` (500 ms), a subsequent `P2` calling `open(f, O_RDWR | O_TRUNC)` hit `others` in `FAN_OPEN_PERM`. Because `P1.1.elapsed() >= patience` and `P1` was not `'R'` or `'D'`, `FAN_OPEN_PERM` set `P1.5 = true` without checking whether `f`'s stamp had changed (`P1.2 != stamp_of(&m)`). `P2` bypassed `parked` and `doubt`/`taken`, truncated `f` to 0 bytes (wiping `EDIT_P1`), and when `C1` later closed its fd `on-behalf` slurped 0 bytes and produced conflict markers.
- **Fix:** Require `x.2 == now` before marking an `inside` holder `at_rest` in `FAN_OPEN_PERM` (still zero extra wait for idle log files after the first check sets `x.5 = true`), and when a parked opener first inserts into `doubt`, set `again = Duration::ZERO` and let the `doubt` check run once before `at_rest` can release it.

### 1.6 `f0c2471` (`Core::settle` & `Core.old`) — `f0a43a4`
- **What broke:** `settle()` called `old.remove(s)` unconditionally before re-retiring `q`. If another file shared stamp `s` (via hard link), `old.remove(s)` silently wiped the other file's `Late` pointer without setting `lost = true`, causing subsequent late reads of `s` to be missed by the other file's `infer()` shortcut.
- **Proof:** Regression test `sim::settle_does_not_drop_another_files_old_stamp` failed before the fix and passes after.
- **Fix:** Use `forget(v, old)` instead of `old.remove(s)` so only `q`'s own `Late` entries are removed, allowing `retire()` -> `point()` to detect any cross-file collision and mark both histories.

### Checked and Confirmed Sound
- **`8a8dfb8` `has_writer(&f)` + writable-fd check:** With `open_files` distinguishing writable fds (`flags & 3 != 0`), `kept` included, and `heir()` fixed, a real save by a helper is no longer falsely discarded while a concurrent active writer's half-written state is still protected.
- **`442b177` (`HANDED = 600s` in `kept`):** Combined with `ec745cb` (searching `kept` in `on-behalf`) and `ceca04d` (kin-first matching so lingering `HANDED` entries cannot hijack unrelated closes), `test/held.py 25` and `test/held.py 25 child` both pass cleanly.

---

## Part 2: 40,000-File Late-Close Stamp Scan Measurement & O(1) Fix (`d341ade`)

### Measurement Setup
- 40,000 watched files across 200 directories (200 files/dir), all touched once so `Core.files` holds all 40,000 histories.
- Workload: 500 rapid `open(O_CREAT|O_RDWR|O_TRUNC)` + `write` + `unlink` + `close` temp files in the watched tree, measuring client wall time and per-thread `/proc/<pid>/task/*/stat` CPU jiffies (under the shared benchmark lock).

### Before vs After
| Metric (40,000 files, 500 unlinked temp files) | Before (`a3f115d`) | After (`d341ade`) | Change |
|---|---:|---:|---:|
| Client wall time | `89.8 ms` | `65.3 ms` | 1.38x faster |
| `Core` thread CPU | `1,100.0 ms` (`+110` jiffies, ~2.2 ms/file) | `30.0 ms` (`+3` jiffies, ~0.06 ms/file) | **36.7x less CPU** |
| Gate thread CPU | — | `30.0 ms` (`+3` jiffies) | — |

### Fix (`d341ade`)
Replaced `Late = Rc<Cell<(bool, Option<Instant>)>>` with `Hist { late: Cell<(bool, Option<Instant>)>, path: RefCell<PathBuf> }` inside the same single `Rc` already shared by a file's versions and `Core.old`. Renames update `Hist.path` in O(1) (`set_path`), and the unlinked-close fallback looks up `opened` via `self.old.get(&o)` in O(1) instead of scanning all 40,000 entries of `self.files`.

---

## Part 3: Resolving Both Caveats from the Prior Report

### Caveat 1: `gate()`'s `lines.clear()` at >20,000 cached threads (`974e1d7`)
- **Live proof (on `a3f115d`):** A reader opened `f.txt` and kept it open while a C helper spawned 20,480 short-lived threads opening `dummy.txt` (~1.5 s), triggering `lines.clear()`. A peer then edited line 20 in-place; `mix()` looked up the reader in `lines`, got `None`, and silently skipped it. When the reader read the new content through its open fd and saved over it, `swarmd` emitted conflict markers.
- **Fix:** Store the `Arc<[i32]>` lineage (`Line`) directly in `Inside` and `Kept` at admission so `mix()`, `at_rest()`, `main_of()`, `others`, `kept` sweep, `on-behalf`, and `doubt`/`taken` never depend on `lines` retaining old entries.
- **After fix:** 20,480-thread flood reproducer merges cleanly with `mixed` firing and 0 conflicts.

### Caveat 2: `doubt`/`taken` picking `v.last()` (`2cf9f9e`)
- **Live proof (on `a3f115d`):** Process `A` read `v0`, peer `X` saved `v1` (`EDIT_X`), an independent double-forked reader `B` (`setsid`, no shared ancestor with `A`) read `v1`, `A` wrote `v0 + EDIT_A` and leaked its fd to `C_A`, `B` opened `s_A` (`O_RDONLY`) and leaked its fd to `C_B`, and `C` triggered `doubt`/`taken`. `v.last()` picked `B` (whose recorded stamp equaled `now` and whose `saw` was `[v1]`) instead of `A`, so `Core` treated `A`'s stale write as based on `v1` and **permanently lost `EDIT_X`**.
- **Fix:** Pick `v.iter().rfind(|x| x.2 != now)` (the last holder admitted before the file reached `now`) instead of `v.last()`.
- **After fix:** Live reproducer preserves both `EDIT_A` and `EDIT_X` with 0 conflicts.

---

## Verification on Final Commit (`b9e3914`)

All tests below ran on the final merged binary (`b9e3914`), compiled with zero warnings:

- `cargo test --release --bin swarmd`: **116 passed, 0 failed** (3.58 s)
- `RUNS=2000 cargo test --release --bin swarmd`: **116 passed, 0 failed** (18.67 s)
- All **7 live reproducers** (1.1, 1.2, 1.3a, 1.3b, 1.4, 3.1, 3.2): **7/7 passed** (verified with `SWARM_DEBUG=1` log markers: `mixed`, `kept`, `on-behalf` 5/5 exact parent, `taken`, `had it already`)
- `test/held.py 25`: **ok** (`edits of A, B, C there [1, 1, 1] times`)
- `test/held.py 25 child`: **ok** (`edits of A, B, C there [1, 1, 1] times`)
- `test/copied.py`: **ok** (2/2)
- `test/noted.py`: **ok**
- `test/busy.py`: **ok** (`0 of 11` closed by itself, `0 of 11` closed by a helper)
- `test/git.sh`: **ok** (8/8 checks)
- `test/table.sh`: **ok** (`rows 480 LOST 0 doubled 0 conflicts 0 lines 482 of 482`)
- `test/editors.sh`: **ok** (26/26 cases)
