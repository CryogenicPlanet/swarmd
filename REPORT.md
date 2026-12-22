# Correctness Review of `next` (`3f48d63..bc8983b`)

Branch: `review` (based on `next` at `bc8983b`, 11 fix commits `0b16593..9bfce00` + this report).  
Scope: correctness only—ways to lose, double, or garble an edit. No style or performance work. Every fix below was backed by a test or live script verified to fail on unmodified `bc8983b` before fixing.

Excluded as already known: `inside` forgetting an opening after 10 s, a swapped-out file deleted from staging while still being written, a file renamed back and forth under load, and the same close told twice while groups are replaced.

---

## 1. What Was Checked

1. **Full diff `3f48d63..bc8983b -- src/`:**
   - Slow-disk rules in `gate()` (`at_rest`, `looks`, `LONGEST`, `others`, `Ev::Jam`, `mixed`, `twice`/`again`).
   - Inherited-fd closes under a child PID (`left`, `past_open`, `open_files`, `doubt`, `taken`, `on-behalf`).
   - Young-file history kept on rename (`past` + `settle`), `Pins::push`/`take`/`release`, `Core.went`, `saved` fallback.
   - `Core::infer` shortcuts (`peak`, `late`, `Core.old`, `retire`, `point`, `settle`, `newest`, `upto`, `undone`/`same`, `lines::settled`, `lines::between`, `lines::apart_by_text`, `lines::shared`).
   - Periodic `trim()` and `sweep()` skipping work (`grown`/`weighed`, `aged`, `self.old.clear()`).
2. **Every `elapsed()`, `retain`, `remove`, `take`, `expire`, `pop_front`, and `clear` in `src/daemon.rs`:**
   - `gate()`: `kin` (1 s / 20k clear), `lines` (1 s / 20k clear), `inside` (10 s), `mixed` (follows `inside`), `taken` (30 s), `looks` (cleared when `parked` empty), `parked` (`patience` / `limit` / `LONGEST`), `doubt`/`doubted`, `doubled`/`rotated` (200 ms), `busy`/`queued`/`held_up` (100 ms).
   - `names()`: `Moves::take`, `Moves::expire` (1 s dir / 3 s file / 60 s held).
   - `Pins`: `push` (cap 25% drain), `take`, `release`, `expire` (30 s).
   - `Core`: `files` (`pop_front` at `keep` / `HISTORY` / 8192), `reads` (per-stamp 64 cap; `keep` / `keep * 6`), `old` (rebuilt in `trim`), `moved` (10 s; `recent` 2 s), `went` (10 s; `remove` on close), `gone` (10 s), `done` (60 s), `awaited` (30 s; `fd_cap`), `loose` (30 s or pinned; `fd_cap`), `displaced` (10 s), `swaps`/`left` (`> 0`).

*(Note: during the initial read of `cf4e1a1`, missing `settle()` in the `past.append(q)` rename path was spotted before fetching `bc8983b`, which fixed it.)*

---

## 2. Bugs Found and Fixed (11 Commits)

Every test/script below failed on unmodified `bc8983b` and passes after its commit.

| Commit | Area | Failure Mode | Reproducer |
|---|---|---|---|
| `0b16593` | `Ev::Moved` (`past` branch) | **Lost edit:** renaming a young file (still in `held`) kept its history under `to` but never recorded `from -> to` in `Core.moved`. A peer who read it under `from` and saved to `from` created a split file instead of following the rename. | `sim::a_young_file_renamed_still_catches_saves_to_its_old_name` |
| `0e12c79` | `Ev::Gone` / `Pins` | **Lost edit:** unlinking a temp file and reusing its name before `Ev::Gone` ran hit `if !p.exists()`, leaving the dead `"p (deleted)"` pin wedged at `q.front()` of `Core.held[p]`. `Pins::take` then returned `None` on the rename of the new file, stranding its pin; if `Ev::Moved` arrived before `Ev::Closed`, `fresh == true` suppressed `went` and dropped the save. | `sim::unlinked_temp_pin_does_not_block_reused_temp_name` |
| `9d6a569` | `Ev::Opened` (`loose` flush) | **Lost peer edit:** when `Ev::Opened` flushed a pending temp save from `Core.loose`, it set `self.at = *closed` but left `self.began = self.now` (the later open's time). If `Ev::Moved` lagged >2 s, `infer()` measured read recency against the later open, dropped valid reads, and overwrote peer edits. | `sim::opened_flushing_loose_save_uses_save_start_time` |
| `8b75381` | `Ev::Moved` (`saved` / `held` expiry) | **Lost edit / lost peer edit:** `saved` dropped any closed temp file older than 2 s (`recent`) and used `self.at` instead of `v.born` for close time. (1) If `loose` was evicted by `fd_cap` and renamed >2 s later, `Ev::Moved` parked the inode in `awaited` forever (lost save); within 2 s, using `self.at` let post-close reads turn the save into an undo of a peer's edit. (2) If `held` was evicted by `fd_cap` (>2 s) or expired at 30 s, `Ev::Moved` missed `replaced-while-writing` or treated the temp file as `settled` and wiped `to`'s history (losing peer edits). | `sim::slow_temp_rename_after_loose_eviction_or_held_expiry` (4 cases) |
| `1078496` | `Ev::Closed` (`gone` / `displaced`) | **Lost edit:** when an in-place writer's open file was unlinked and its path was then renamed twice (`a -> mid -> final`) or >2 s / >10 s before the writer closed, `Ev::Closed` only checked one hop of `Core.moved` within `recent` (2 s) and dropped the save into `loose` even though the renamed file still held the `opened` stamp in `Core.files`. | `sim::late_unlinked_inplace_close_follows_renames_and_opened_stamp` (2 cases) |
| `383a8de` | `Ev::Closed` (`done` 60 s expiry) | **Lost peer edits (revert):** `Core.done` expires after 60 s while `Core.files` keeps stamps for 600 s. A late duplicate close of an already-recorded unlinked version (e.g. a child exiting >60 s later with an inherited fd after `gate` took the save early) missed `done`, ran `merge` with `base == head`, and reverted all edits from the last minute. | `sim::late_duplicate_close_after_done_expires_does_not_revert` |
| `8a8dfb8` | `gate()` (`taken` 30 s expiry / inherited close) | **Garbled file (conflict markers):** when a child holding an inherited writable fd closed it after `taken` expired at 30 s (or when the prior save wasn't taken via `doubt`) while another writer had truncated the file in place, `gate` saw nobody in `inside` had left, missed `taken`, and slurped the 0-byte mid-write file as a save—producing conflict markers across the whole file when the writer closed. Fixed by keeping `taken` for `KEEP` (600 s) and setting `late = true` when `has_writer(&f)` is true on an unknown-process close. | Live 37 s inherited-fd reproducer (failed with `<<<<<<< saved first` on `bc8983b`, passes after `8a8dfb8`) |
| `ecec1b5` | `Ev::Moved { dir: true }` | **Lost edit:** renaming a directory updated `watches` and `files`, but left `awaited`, `displaced`, `gone`, `went`, `swaps`, `left`, and `held` pointing at the old directory prefix. A late close for an awaited temp save in the renamed folder then missed `files` and lost its edit. | `sim::dir_rename_updates_awaited_path` |
| `755a6de` | `Core.went` | **Lost edit:** `Ev::Closed` called `self.went.remove(&path)` on the first close (even when the filter rejected it). When a tool reused one temp name multiple times while its pins were dropped and the moves arrived before the closes, only the first close followed `went` and later saves were filed under the temp name. Fixed by counting pending moves in `went` and decrementing only when consumed. | `sim::reused_temp_name_keeps_went_for_multiple_closes` |
| `f5398e5` | `Core.reads` (64 cap) | **Lost peer edit:** `Ev::Opened` capped `Core.reads[stamp]` at 64 entries and evicted slot 0 (first-seen order, even if that process re-read moments ago). With 65+ readers (agents or short-lived tools) on one version, an earlier reader lost its read record and overwrote a peer's edit when saving >2 s later. Fixed by raising the cap to 4096 and evicting by oldest last-read time (`x.1`). | `sim::many_readers_do_not_evict_active_reader` |
| `9bfce00` | `lines::settled` | **Shortcut disagreement / test panic:** `lines::lines()` uses `str::lines()`, which strips both `\r\n` and `\n`, so `"b\r\n"` and `"b\n"` have distance 0, while `lines::settled()` compared raw `split_inclusive('\n')` slices. With mixed LF/CRLF candidates, `settled` returned `true` even when older CRLF candidates had smaller `apart` distance and knocked `h` out of the top 3 in `ranked()`, tripping `assert!(!checked() || ranked() == last)`. Fixed by returning `false` when any candidate contains `\r`. | `lines::settled_agrees_with_closest_on_crlf` |

---

## 3. What Was Looked At and Believed to Be Right (and Why)

- **`Core::infer` `peak` / `late` / `Core.old` / `newest` shortcut (`src/daemon.rs:1375-1405, 1667-1680`):**
  - `short` is only enabled when `!late.0 && !self.debug && undone.is_none() && ago(self.began, self.jam) >= self.recent`.
  - Under `ago(self.began, self.jam) >= self.recent`, `lately(t)` reduces exactly to `ago(self.began, t) < self.recent`, so `counts(t)` reduces to `ago(self.began, t) < self.recent` regardless of `mine(t)`.
  - For every retired index `j <= i < head`, `q[i].peak.max(late.1)` is a valid upper bound on every read timestamp `x.1` recorded for `q[j]`: reads before retirement are captured monotonically into `q[j].peak` via `retire()`, reads after retirement update `late.1` via `Core.old`, `set_aside` and cross-history stamp collisions set `late.0 = true` (disabling `short`), and `trim()` rebuilds `Core.old` from all non-head versions without clearing `late.0`.
  - When `newest()` breaks at `i < head`, `ago(self.began, b) >= self.recent` guarantees no `j <= i` satisfies `counts`, and `before >= b` guarantees no `j <= i` can beat `before` in `max_by_key` (which picks the last/newest element on ties). After `bc8983b` added the missing `settle()` in the `past` branch, every history join updates `upto`, `peak`, `late`, and `Core.old`.
- **`lines::between` and `line_merge` (`src/lines.rs:43-82`, `src/daemon.rs:1190-1202`):**
  - `shared()` aligns `head` and `tail` strictly to `\n` boundaries (always UTF-8 char boundaries) across all texts simultaneously.
  - `between()` expands `head`/`tail` outward up to 8 lines whenever the immediate boundary line appears inside the middle slice of any text, preventing `diffy` from shifting a hunk across the cut. Verified exhaustively by `merging_only_where_they_differ_changes_nothing` and `comparing_only_where_they_differ_changes_nothing`.
- **`lines::apart_by_text` and `lines::contender` (`src/lines.rs:18-23, 169-173`):**
  - `apart_by_text` strips only lines identical in both texts (which cancel in multiset symmetric difference `apart`) and falls back to full `lines()` when the differing span exceeds 2048 bytes.
  - `contender` only prunes when `best.0 == 1`, both texts end in `\n`, `a != b`, and either byte length difference alone is `>= best.1` or `distance != 1` without a `grew` (`\n` -> space/tab) transition at the first differing byte. Verified by `pruning_never_skips_a_winner`.
- **`lines::settled` on pure-LF files (`src/lines.rs:132-161`, after `9bfce00`):**
  - With `\r` rejected and trailing `\n` required on all texts, `str::lines()` and `split_inclusive('\n')` are in exact bijection. Because `out` and `put` are disjoint and appear nowhere else in `h` or in any `j`'s `theirs`, every `j` has `apart(j, new) = apart(j, h) + apart(h, new) >= apart(h, new)`, so `h` (largest index) can never be displaced from `c[0]`. And because `theirs`/`here` are separated from `out`/`put` by at least one line not present in `theirs`/`here`, `diffy` produces both hunks for `j -> new`, giving strictly higher `cost(j, new) > cost(h, new)`. Verified exhaustively on up to 4-line texts (`RUNS=2000` `the_newest_wins_only_when_it_would_anyway`).
- **`Core::infer` `pick()` under `Ev::Jam` (`src/daemon.rs:1710-1723`):**
  - `mine(t)` filters out pre-save reads only for the exact same `(tid, pid)` thread, never for sibling threads in a shared process (avoiding dropping a peer agent's edit in a multi-agent process like Node). Verified by `a_neighbour_in_the_same_process_saved_during_a_jam` and `replacing_your_own_line_after_a_jam`.
- **`gate()` `at_rest`, `others`, `mixed`, and `again`/`twice` (`src/daemon.rs:422-481, 613-622, 685-714, 867-900`):**
  - `at_rest` requires two consecutive calm looks 50 ms apart on both the thread and its main thread before treating a writer as parked/log-like, and checks `/proc/{t}/wchan` for `fanotify`/`percpu_rwsem` so a deadlock on ourselves or filesystem freeze does not stall the tree.
  - Whenever an opener is admitted alongside an existing holder (`late` or `others` cleared via `x.5`), `mix()` records them in `mixed[ino]` and sends `Ev::Opened { again: true }` on close so the reader's `infer()` won't falsely treat saving the earlier version as an undo (`having_been_there_is_not_having_read`).
  - `again` checks `x.3 != fan` plus matching `/proc/{tid}/syscall` (when recorded under `doubled` or `main`), and falls back to `!others && !waited` so a second open never bypasses parking when someone else is writing.
- **`Core::trim()` / `Core::sweep()` lazy weighing and read ageing (`src/daemon.rs:2437-2520`):**
  - `trim()` still pops versions older than `keep` on every sweep; it only skips summing total bytes and rebuilding `self.old` while `keep == KEEP`, `grown < budget / 64`, and `< 30 s` elapsed.
  - `sweep()` checks aged reads every `keep / 40` (15 s at default `KEEP = 600 s`) and retains reads on live version stamps for `keep * 6` (1 hour).
- **`Core.gone` 10 s expiry (`src/daemon.rs:2493-2496`):**
  - If a file is deleted and recreated by someone who never read it, and takes >10 s before closing, `gone` expires while `self.files[p]` stays—yet `infer()` sees no reads for that writer, picks `base == head`, and takes the new file as-is without merging. The only remaining 10 s window is an editor that moves `f -> f~` (`set_aside`) and leaves `f` absent for >10 s before creating the new `f` (not observed in practice; `f~` still holds the old content).
- **`Moves::expire` (`src/daemon.rs:985-1000`):**
  - Linux emits `IN_MOVED_FROM` and `IN_MOVED_TO` synchronously inside `vfs_rename`; `Moves::expire` only triggers if >3 s elapse on the `names` thread between reading a buffer split right between the two events, and extends to 60 s for pinned temp files still inside `root`.
- **Unproven caveats (not fixed—no failing test):**
  - `gate()`'s `lines.clear()` at >20,000 cached threads could briefly drop a dead thread's `Line` while it is still referenced by `inside`, causing `main_of`/`mix`/`on-behalf` to fall back to `tid` or empty `who` if that thread has already exited.
  - `gate()`'s `doubt` `taken` path (`let x = v.last()`) assumes the last entry in `inside[ino]` is the writer when `v.len() > 1` and every entry in `v` left without a close event (requires two distinct processes simultaneously leaking inherited fds on the same inode).

---

## 4. Verification

All checks run on Linux after commit `9bfce00`:

- `cargo test --release --bin swarmd`: **114 passed, 0 failed, 2 ignored (`bench`, `pairs`)**, 0 warnings.
- `RUNS=2000 cargo test --release --bin swarmd`: **114 passed, 0 failed** (including 4-line exhaustive `lines::the_newest_wins_only_when_it_would_anyway`, 320.15 s).
- `cargo test --release --bin swarmd -- --ignored sim::check::pairs`: **1 passed** (110,552 exhaustive two-agent schedules, 40.14 s).
- Live 37 s inherited-fd / `taken`-expiry reproducer: **PASS** (`one\nA\ntwo\nC\nthree\nfour\nB\nfive\n`; failed on `bc8983b` with conflict markers).
- `test/copied.py`: **2/2 ok** (`next writer waited 1 ms`; `mine 1 times, other 1 times`).
- `test/git.sh`: **8/8 ok**.
- `test/table.sh`: **rows 480, LOST 0, doubled 0, conflicts 0, lines 482 of 482**.
- `test/skip.sh`: **pass**.
- `test/editors.sh`: **26/26 ok**.
