# Hardening Report (`hardening` merged as `adf6d99`, plus `old-reads`)

Hardening work on `swarmd` from `gate2` through `7f0e2a5` (merged to `main` as `adf6d99`) toward a strict no-lost-edit guarantee under group switches, disk stalls, thread-pooled multi-agent runtimes (Claude Code), `/proc/*/fd*` lookers, and aggressive inode reuse, followed by the `old-reads` investigation.

---

## 1. Summary of Changes (`ebe24ae..7e0477c`)

| Commit | Area | Problem Fixed |
|---|---|---|
| `ebe24ae` | `Core::infer` | Stale old text from a process that read `i` and saved nothing since no longer triggers `undone`; peers' edits survive. |
| `27c350f` | `gate` | Never store/compare `"running"` as a syscall identity; `DOUBTFUL` and `O_WRONLY`/`O_TRUNC` opens never count as reads. |
| `54af676`, `4c258bf` | `gate` | Check `O_WRONLY`/`O_TRUNC` on sharded opens when a multi-writer process (or `Core::put`) wrote the file lately (`PeerWrites`). |
| `1bb0a03`, `5e708d3`, `16864eb` | `gate` | Key `heard` by stamp + time for cross-thread pools; treat changed stamp on retiring group as live while pre-switch opens remain; check `taken` stamp + `has_writer` before dropping as `had`. |
| `ce7fa59`, `17ac0f3`, `d5d2052` | `load` | Add `POOL=1`, `POOL=all`, and `claude` styles (exact traced Claude Code syscall sequence on an 8-thread shared pool) to `hammer` and `endure`. |
| `6ca0108`, `64d6a09` | `gate` | Handle stolen `__fput` closes reported under `gate_tid` (from `/proc/<pid>/fdinfo` or `/proc/<pid>/fd`) or a foreign looker (`lsof`/`fuser`/`htop`); deliver `gate_tid` write closes even without an `inside`/`kept` record and clear unknown looker lineage to `tid=0, who=[]`. |
| `144e800`, `bfccd55` | `gate` | Track per-thread new-open sequence (`last_ev`, advancing only on answered new `FAN_OPEN_PERM`) so pool threads opening another file no longer look in-flight on their first open; require changed stamp on `sole_answered_wrote`; amortize `last_ev` cleanup. |
| `3eb94f6`, `0156bd8`, `2359d46`, `7e0477c` | `gate` + `Core` | Add bounded `OwedWrites` safety net under all close-drop paths (`repeat`, `had`, `somebody is writing`, `shared late`, `changing`, `unreadable`): pins `File` in memory, waits for `!has_writer` (or `before_admit` with `!other_writing` checking both `inside` and `kept`), rescues empty saves once closed, bounds `sent` to 30 s / 65,536 oldest-first, drops already-recorded stamps in `Core::save` even after `done` expires at 60 s, wakes parked waiters only when an entry clears, rescues oldest idle entry under cap or fd pressure before ever dropping (and logs `LOST` if unreadable). |
| `1daa20d` | `chaos` | Compile-time `chaos` feature (`CHAOS_DROP`, `CHAOS_SEED`) injecting random dropped write-closes across all 5 drop reasons to verify `OwedWrites` live (`test/chaos.sh`, `test/pool.sh`). |
| `5426cdd`, `5a07443` | `gate` | Detect recycled inodes via `FS_IOC_GETVERSION` (`i_generation`, with `btime > old_mtime` fallback) so stale holders never stall new temp files for `patience` or trigger empty `doubt` `taken` closes; unconditionally overwrite `ino_gen` when admitting with empty `inside` and `kept`. |
| `82421be`, `7396cf3` | `gate` | Re-stat after reading in `slurp_raw` (retrying up to 3x) so short reads never pair with a stale stamp; distinguish `RawSlurp::Changing` from `Unreadable` and route `Changing` to `OwedWrites` (leaving holder records intact in `take_before_admit`/`doubt`). |
| `89bddd6` | `Core` + `gate` + `load` | Ignore empty closes (`len == 0`) from displaced or deleted inodes (`!on_disk`, logged as `ignored-empty`); hand `f` directly to `Core`/`OwedWrites` on `FAN_CLOSE_WRITE` and rescue without `try_clone()` (0 lost at `RLIMIT_NOFILE=128`); route `Unreadable` closes to `OwedWrites` with logging; add `emptied` counter to `hammer`. |
| `9d5dd3c` | `gate` | Guard `taken`, `heard`, and `OwedWrites::sent` with `Option<u64>` inode generation; call `inode_gen` lazily in `admit()` only when `!had_holders`. |

Note on `stale_ino_gen_is_overwritten_when_admitting_recycled_inode`: forcing the exact live sequence from outside on a normal build requires a real dropped write-close so `rescue_owed` drains the last holder from `inside` right before ext4 recycles the inode. Because all known false drops are closed (`rescued=0` across all normal rounds), the live sequence is covered by the `chaos` runs (which exercise `rescue_owed` draining `inside` under active ext4 inode reuse hundreds of times per run) alongside the unit test.

---

## 2. Audit of Every Map Keyed by an Inode Number

### `gate` maps (`src/daemon.rs`)

- **`inside`, `kept`, `known`, `mixed`, `doubt`, `ino_gen`**: Protected by `FS_IOC_GETVERSION` (`ino_gen`). While any holder lives in `inside` or `kept`, a recycled inode number presents a different generation on `FAN_OPEN_PERM` and immediately clears all six maps (`btime > old_mtime` fallback on filesystems without generation numbers). On fresh admission when both `inside` and `kept` are empty, `ino_gen` is unconditionally overwritten (`5a07443`, lazy ioctl in `9d5dd3c`).
- **`taken`**: Unpinned (`KEEP` = 10 min). Previously vulnerable if `inside`/`kept` drained before reuse and a new file closed while `has_writer(&f)` was true. Fixed in `9d5dd3c`: stores `Option<u64>` generation and requires `x.3 == inode_gen(&f)`.
- **`heard`**: Unpinned (active during group overlap + 5 s). Previously vulnerable to same-tick same-size reuse on ext4. Fixed in `9d5dd3c`: stores `Option<u64>` generation and requires `pgen == inode_gen(&f)` (and `inode_gen_fd(ev.fd)` in the retiring-group drain loop).
- **`OwedWrites::sent`**: Unpinned shortcut (30 s / 65,536 cap). Fixed in `9d5dd3c`: stores `Option<u64>` generation alongside `Stamp` and matches both. (`OwedWrites::entries` holds an open `File` fd on every pinned inode, so the kernel cannot recycle its number while in `entries`.)
- **`proc_opened`**: Fail-open only. A stale `(mp, ino)` match can only set `opened_after = true`, preventing a `repeat` skip so the close is handled rather than dropped. Cannot lose a save or admit a second writer.
- **`peer_writes` (`by_proc`, `merged`)**: Advisory only. A stale match can only trigger one extra `/proc/<tid>/syscall` check on `admit()` (accurate for the new open). Cannot lose a save or break mutual exclusion.

### `Core` maps (`src/daemon.rs`)

All four inode-keyed maps in `Core` pin the inode on disk or via an open file descriptor for the entire lifetime of the entry, so the filesystem cannot recycle the inode number while any entry exists:

- **`displaced`**: Created only after `aside()` or `put()` moves/exchanges the inode to `.git/swarmd/<wname>` (`nlink >= 1`). `wname` is unlinked only inside `sweep()` at the exact moment `displaced.retain(...)` removes the entry (or when an overwrite replaces the same live inode).
- **`awaited`**: Stores the open `File` fd `(now, to, f, born)`, pinning the inode until `remove` or `retain` drops `f`.
- **`loose`**: Stores the open `File` pin `(when, stamp, body, who, pin, tid, began)`, pinning the inode until `remove` or `retain` drops `pin`.
- **`held.names` / `held.counts`**: Stores the open `File` pin `k`, pinning the inode until `take`, `release`, or `expire` drops `k`.

---

## 3. Audit of the Four `slurp()` Calls in `Core`

Each converts `RawSlurp::Changing` into `None`:

1. **`Core::adopt`** (`src/daemon.rs`, startup directory walk): Skipping a `Changing` file leaves it unadopted during the initial scan; the active writer modifying it emits `FAN_CLOSE_WRITE` (or `Ev::Moved`) when it finishes, which adopts/saves the complete file.
2. **`Core::found`** (`#[cfg(test)]`): Simulator setup helper only; never called in the daemon.
3. **`Ev::Moved` (`held == None`)**: Runs immediately after `if has_writer(&f) { return None }`. `Changing` here means a new writer opened and started modifying `to` in the microseconds between `has_writer(&f)` and `slurp(&f)`. Returning `None` avoids reading a torn text; if the close at `from` was seen (`saved`), the `saved` branch still merges it, and the new writer's own `FAN_CLOSE_WRITE` delivers its save.
4. **`Ev::Rescan` (`IN_Q_OVERFLOW`)**: Skipping a `Changing` file during an inotify-overflow rescan is safe because fanotify is separate from inotify and did not overflow; the active writer's `FAN_CLOSE_WRITE` still arrives and saves it.

---

## 4. Why `Stamp = (ino, mtime, size)` Does Not Collide on ext4 (and the Kernel Limit)

Measurements on ext4 (Linux `6.18.35`, no `fsync`, identical-length different texts):

- **Zero `stat` calls between 20 creates**: 8+ consecutive files receive the exact same 4 ms coarse `mtime_ns` (e.g. `940748978`).
- **With `fstat` per save (as `gate` calls `f.metadata()` on every `FAN_OPEN_PERM` and `FAN_CLOSE_WRITE`)**:
  - 1 thread, 5,000 create+write+fstat+close+unlink (64 distinct inodes): **0 collisions** (fine-grained nanosecond `mtime_ns`).
  - 8 threads, 20,000 `tmp+rename` saves of 5,016 B over 4 files (1,332 distinct inodes, no daemon): **0 collisions**.
  - 8 threads with `swarmd` `89bddd6`, 4,000 `tmp+rename` saves of 5,016 B over 4 files (3,898 distinct inodes): **0 collisions**.

**Why**: Linux `6.13+` enables multigrain timestamps (`FS_MGTIME`) on ext4. Calling `f.metadata()` in `gate` on `FAN_OPEN_PERM` (before `write()` can execute) sets `I_CTIME_QUERIED`, so the subsequent `write()` receives a fine-grained nanosecond timestamp. In addition, `held`, `loose`, and `displaced` pin inodes while in flight (`3,898` distinct inodes for `4,000` saves with `swarmd` vs `1,332` for `20,000` without).

**Kernel limit**: On ext4 under Linux `< 6.13` (without `FS_MGTIME`), `current_time()` remains 4 ms coarse even after `fstat()`. Two equal-length saves on a recycled inode within one 4 ms tick (after pins are released) could share `(ino, mtime, size)` and collide in `Core::done` / `v.stamps`. If Linux `< 6.13` ext4 support needs this closed without extra memory, packing the 32-bit `i_generation` into the upper 32 bits of `Stamp.0` when `ino <= u32::MAX` eliminates it completely.

---

## 5. Shared-TID Audit and `POOL=all` In-Place Deadlock Analysis

### Shared-TID / Single-PID (`claude`) Audit
- `Core::stats` (`tid == 0`): safely skips `writer == 0` in `writers` while still counting total saves.
- `Core::infer` `own` and `mine`: both guard with `self.tid != 0`. Under an 8-thread shared pool (`claude`), `tid` is whichever pool thread closed the temp file, so unrelated agents share `tid`. During a traced `claude` + looker run on `64d6a09`, one edit (`TAG-1-79-`) was lost when three agents read `id=11070`, agent 1 saved `11220` (`+TAG-1-79-`) at `+82 ms`, and agent 3 saved `11311` (`+TAG-5-79-`) at `+2.20 s` (`> self.recent`) closing on the same pool thread `tid` as `11220`; `mine(t)` excluded `11070` and chose `base=11220`, deleting `TAG-1-79-`. (Left unchanged in this branch as requested; tracked for follow-up.)
- `Core::reads` is process-wide (`Line`): in a single-PID runtime, if agent B saves `v1` and reads `v1`, and agent A later saves unchanged `v0` (from an older read), `undone` can see `own && read(head)` and revert B's edit (observed once in `again-switch` when a read of `head` existed in the same PID).

### `POOL=all` 4-Thread In-Place Deadlock
- In `POOL=all` with 4 threads and in-place writes (`hammer-all-inplace-tip`), all 4 pool threads can park in `FAN_OPEN_PERM` (`'D'`) waiting on files whose `write`/`close` jobs sit behind them in the same 4-thread pool queue, crawling at `LONGEST` (10 s) timeouts (~5 saves/s).
- Does **not** affect Claude Code, which always writes new temp files (`O_CREAT|O_EXCL`) and renames them, never writing in place.
- For Node scripts that write in place on a tiny shared pool: (a) a holder whose own `tid` (or entire process pool) is parked waiting on us for another file cannot be writing this one (`waits_for_us` on its own open), so waiting `LONGEST` cannot help it finish; (b) admitting a read-only waiter or a file whose holder has not modified the stamp (`x.2 == now`) breaks the cycle without allowing a second writer to truncate a half-written file; (c) in the worst case where every parked waiter is a writer on an already-modified file, `take_before_admit` snapshots/keeps aside any partial write so no loss is silent.

---

## 6. Verification Results (Hardening: `89bddd6`, `7e0477c`, `fb19db0` / `7f0e2a5`)

Builds and filesystems are kept strictly separate below:
- **ext4**: 8-vCPU host, ext4, Linux 6.18.35
- **btrfs (16-thread)**: 16-thread host, btrfs, Linux 7.3.10
- **btrfs (shared)**: 8-thread shared host, btrfs, Linux 6.18 (stopped after `mixed-p1` + 1 `claude-look` round once full 60-round `7e0477c` btrfs testing moved to the 16-thread host)

### 6.1 Pool Stress Suites (`test/pool.sh`, 64 agents × 160 calls = 10,240 edits/round)

| Build | Filesystem | `claude` | `rename-p1` | `mixed-p1` | `claude-look` | `rename-p1-look` | `mixed-p1-look` | Total Edits | Lost / Dup / Emptied / Conflicts / Rescued |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| `64d6a09` (before inode-gen) | ext4 | 10/10 | 10/10 | 9/10 | 6/10 | 10/10 | 10/10 | 614,400 | 5 bad rounds (recycled-inode empty-body bug) |
| `89bddd6` | ext4 | 10/10 | 10/10 | 10/10 | 10/10 | 10/10 | 10/10 | 614,400 | `0 / 0 / 0 / 0 / 0` |
| `89bddd6` | btrfs (shared) | 10/10 | 10/10 | 10/10 | 1/1 | — | — | 317,440 | `0 / 0 / 0 / 0 / 0` (stopped early per plan) |
| `7e0477c` | ext4 | 3/3 | 3/3 | 3/3 | 3/3 | 3/3 | 3/3 | 184,320 | `0 / 0 / 0 / 0 / 0` |
| `7e0477c` | btrfs (16-thread) | 10/10 | 10/10 | 10/10 | 10/10 | 10/10 | 10/10 | 614,400 | `0 / 0 / 0 / 0 / 0` (most `behind=7–11 ms`) |
| `fb19db0` / `7f0e2a5` | ext4 | 3/3 | 3/3 | 3/3 | 3/3 | 3/3 | 3/3 | 184,320 | `0 / 0 / 0 / 0 / 0` |
| `fb19db0` / `7f0e2a5` | btrfs (16-thread) | 3/3 | 3/3 | 3/3 | 3/3 | 3/3 | 3/3 | 184,320 | `0 / 0 / 0 / 0 / 0` |

### 6.2 `chaos` Suites (`test/chaos.sh`: `inplace`, `rename`, `mixed-p1`, `claude`, 10,240 edits each)

Every passing run verified exact `OwedWrites` accounting (`dropped + real == rescued + covered`, `replaced = 0`, `failed = 0`, `pending = 0`, `dropped_owed = 0`, `conflicts = 0`, `panics = 0`).

| Build | Filesystem | Runs | Dropped Closes | Total Edits | Result |
|---|---|---:|---:|---:|---|
| `7e0477c` | ext4 | 24 (seeds 1–5 at 1/20 + seed 42 at 1/3) | 24,300 | 245,760 | **24/24 PASS** (`0` lost, `0` dup, `0` conflicts) |
| `7e0477c` | btrfs (16-thread) | 24 (seeds 1–5 at 1/20 + seed 42 at 1/3) | 24,300 | 245,760 | **24/24 PASS** (`0` lost, `0` dup, `0` conflicts) |
| `fb19db0` / `7f0e2a5` | ext4 | 8 (seeds 1–2 at 1/20) | 4,197 (incl. 1 real) | 81,920 | **8/8 PASS** (`0` lost, `0` dup, `0` conflicts) |
| `fb19db0` / `7f0e2a5` | btrfs (16-thread) | 8 (seeds 1–2 at 1/20) | 4,196 | 81,920 | **8/8 PASS** (`0` lost, `0` dup, `0` conflicts) |

### 6.3 Full Check Table (`7e0477c` and `fb19db0` / `7f0e2a5`)

| Check | `7e0477c` (ext4) | `7e0477c` (btrfs) | `fb19db0` / `7f0e2a5` (ext4) | `fb19db0` / `7f0e2a5` (btrfs) |
|---|---|---|---|---|
| `RUNS=2000 cargo test --release --bin swarmd` | 144/144 ok (`18.17s`) | 144/144 ok (`13.40s`) | 144/144 ok (`2.76s` default) | 144/144 ok (`2.67s` default) |
| `tests/cli.rs` | 5/6 (no systemd session) | 6/6 ok (`0.53s`) | — | 6/6 ok (`0.50s`) |
| `sim::check::pairs` | ok (`37.17s`) | ok (`28.29s`) | ok (`37.07s`) | ok (`28.34s`) |
| `--features checked` under load (4 modes × 10,240) | 4/4 clean, `0` `" CHECK "` mismatches | 4/4 clean, `0` `" CHECK "` mismatches | — | — |
| `test/answered.py` | 14/14 ok (`reused=4`) | 13/13 ok + `recycled-inode-empty` `reused=0` | 14/14 ok (`reused=4`) | 13/13 ok + `recycled-inode-empty` `skip` (exit 0) |
| `test/stall_repro.py` | 8/8 ok | 8/8 ok | 8/8 ok | 8/8 ok |
| `test/stuck.py` (`same-inode` without `2df03cc`) | **FAIL** (`E waited 0.0 s` on same ino 15) | **FAIL** (`E waited 0.0 s` on same ino 15) | — | — |
| `test/stuck.py` (all 4 cases: `plain`, `saves-inplace`, `saves-rename`, `same-inode`) | — | — | **4/4 ok** (`E waited 6.9 s` on `same-inode`; all 4 edits `=1`, no markers/stray) | **4/4 ok** (`E waited 7.0 s` on `same-inode`; all 4 edits `=1`, no markers/stray) |
| `test/git.sh` / `editors.sh` / `table.sh` | 8/8, 26/26, 480/480 | — | — | — |
| `test/kill.sh` / `stall.sh` | 0/20 stuck, 8/8 stall `LOST 0` | — | — | — |
| `busy.py` / `held.py` (+`child`) / `noted.py` / `copied.py` / `order.py` | all ok | — | — | — |
| `test/soak.sh` (12 modes × 2 rounds) | 24/24 clean (`0` lost/dup) | — | — | — |
| `RLIMIT_NOFILE=128` & `256` `claude` | `0` lost/dup/emptied | — | — | — |

### 6.4 Gate Cost vs `gate2` (`7e0477c`, 5 alternating pairs, idle ext4 host)

| Operation | Daemon off | `gate2` | `7e0477c` | Delta (`7e0477c` vs `gate2`) |
|---|---:|---:|---:|---:|
| `read_open_close` | `3.7 µs` | `55.5 µs` | `57.3 µs` | `+1.8 µs` (`+3.3%`, within noise) |
| `inplace_save` (single thread) | `220.5 µs` | `94.4 µs` | `91.2 µs` | `-3.1 µs` (`-3.3%`) |
| `rename_save` | `83.4 µs` | `148.8 µs` | `146.9 µs` | `-1.9 µs` (`-1.3%`) |
| `mt_inplace_save` (multi-thread, hot files) | `243.0 µs` | `101.4 µs` | `140.9 µs` | `+39.5 µs` (`+38.9%`) |

**Why `mt_inplace_save` increased (`+39.5 µs`):**
In `gate::admit()`, when `PeerWrites::has(tid, main_pid, ino)` is true — meaning this process is known to have written from more than one thread lately AND the file was written or swapped by `Core::put` within `KEEP` — the gate reads `/proc/<tid>/syscall` (`call(tid)`) on sharded opens to check whether the open used `O_WRONLY`/`O_TRUNC`/`creat` (`WRITE_ONLY`). Without this check, a thread in a single-PID runtime that opens a file `O_WRONLY|O_TRUNC` and writes an unchanged older text would be miscounted as having read `head`, triggering `Core::infer`'s `undone` branch and silently wiping peer edits (`quiet-write-only` in `test/answered.py`). Single-thread tools and separate-process swarms do not trigger `PeerWrites::has()` and pay `0 µs`; Claude Code always writes new temp files (`O_CREAT|O_EXCL`) and renames them, so it never hits the in-place path (`rename_save` is `-1.3%`). Left for `gate-fast` to optimize (e.g. caching or narrowing `PeerWrites` lookup / avoiding `/proc/<tid>/syscall` when `m.len() == 0` or not needed).

---

## 7. `old-reads` Investigation (`DESIGN.md` Known Issue 5 & Known Issue 7)

### 7.1 Root Cause & Confirmation Across Filesystems
In `Core::infer()`, reads older than `RECENT_MS` (2 s) were excluded from `from` whenever the process had saved since. In a single-process multi-agent runtime (Claude Code's 8-thread pool or `hammer` with 64–1,000 agents), saves queue behind the shared pool so read-to-save latency easily crosses 2 s even with `GAP_MS=150`:
- **ext4 (`fb19db0`, `claude 1000/500`, 3,000 edits)**: `RECENT_MS=2000` lost `64, 91, 69, 44, 61` edits across 5 runs (plus `2–5` doubled and `2–5` conflict markers per run); `10000` and `60000` lost `0` in all 5 runs.
- **btrfs (shared laptop, `89bddd6`, `claude 1000/500`)**: `RECENT_MS=2000` lost `21` of 3,000; `10000` and `60000` lost `0` of 3,000. This confirms the `8–30` losses seen on the `fresh` branch at `claude 1000/500` were this same `RECENT_MS` cliff.
- **Any fixed clock only moves the cliff**: at 5,000 agents or a 120 s think time, even `10 s` or `60 s` fails.

### 7.2 Clock-Free Rule (`src/daemon.rs`)
1. **Split `MOVE_WINDOW = 2 s` out of `infer`**: rename-following (`moved`), `saved` at `from`, `echo`, `settled`, and the unknown-lineage fallback keep their own 2 s constant so rename semantics are untouched.
2. **Clock-free candidate retention in `Core::infer`**:
   - Every version in history that `who[level]` read stays a candidate for as long as the version remains in history (`KEEP` = 10 min, bounded by `HISTORY`), **unless** `level == 0`, the saving process is single-threaded (`!multi_tid`, tracked per PID via `Core::proc_tids`), AND `saves_after > 0 && real_reads <= saves_after` (the single-threaded process has provably saved after every real read it made of that version).
   - Single-threaded processes keep a sound clock-free early stop in `newest()` using `Version::multi_read` + `peak`/`late` (verified with `0` mismatches under `--features checked` and `RUNS=2000`).
   - Multi-thread / pool processes (and single-threaded async processes where multiple coroutines read the same version, `real_reads > saves_after`) keep all in-history reads as candidates, and content distance decides.
3. **Reverse scan in `ranked()`**: iterating `from.iter().rev()` instead of forward prunes older versions on growing hot files immediately by line-count difference (`abs_diff(count) >= c[2]`), making hot-file merging ~38–40% faster even with an unbounded candidate list.

### 7.3 Five-Run Comparison: `2 s`, `10 s`, `60 s` (`fb19db0`) vs Clock-Free (`old-reads`)

#### Correctness under queue and read-to-save gaps (5 runs each, ext4)

| Workload | `RECENT_MS=2000` | `RECENT_MS=10000` | `RECENT_MS=60000` | **Clock-free (`old-reads`)** |
|---|---|---|---|---|
| `claude 1000/500` (`PAUSE=1000 GAP=150`, 3,000 edits) | **LOST**: `64, 91, 69, 44, 61` (dup `2–5`, markers `2–5`) | `0, 0, 0, 0, 0` (`171–196 edits/s`) | `0, 0, 0, 0, 0` (`170–178 edits/s`) | **`0, 0, 0, 0, 0`** (`240–287 edits/s`, `behind=29–53 ms`) |
| `gap3000 claude` (64 agents, 20 files, 384 edits) | **LOST**: `91, 112, 95, 82, 69` (markers `9–32`) | `0, 0, 0, 0, 0` | `0, 0, 0, 0, 0` | **`0, 0, 0, 0, 0`** (`0` dup, `0` markers, `0` conflicts) |
| `gap3000 rename` (64 agents, 20 files, 384 edits) | **LOST**: `122, 141, 118, 107, 115` (markers `39–105`) | `0, 0, 0, 0, 0` | `0, 0, 0, 0, 0` | **`0, 0, 0, 0, 0`** (`0` dup, `0` markers, `0` conflicts) |

#### Long read-to-save gaps (`test/old_reads.py`, 64 agents in one Claude-style pool, staggered peers)

| Gap | `fb19db0` (`2 s`) | **Clock-free (btrfs)** | **Clock-free (ext4)** |
|---:|---|---|---|
| `1 s` | `0` lost | **`0` lost, `0` dup, `0` conflicts** | **`0` lost, `0` dup, `0` conflicts** |
| `5 s` | **16 lost, 16 markers** | **`0` lost, `0` dup, `0` conflicts** | **`0` lost, `0` dup, `0` conflicts** |
| `30 s` | **26 lost, 11 markers** | **`0` lost, `0` dup, `0` conflicts** | **`0` lost, `0` dup, `0` conflicts** |
| `120 s` | (fails > 2 s; `60 s` also fails at 120 s) | **`0` lost, `0` dup, `0` conflicts** | **`0` lost, `0` dup, `0` conflicts** |

#### Hot-File Cost (5 runs each, `behind` = daemon catch-up time)

| Workload | `RECENT_MS=2000` | `RECENT_MS=10000` | `RECENT_MS=60000` | **Clock-free (`old-reads`)** |
|---|---:|---:|---:|---:|
| `hot4-grow` btrfs (32 agents, 12,800 edits, 4 files, 3,200 vers/file) | `12.98 s` (`12.2–13.8 s`) | `12.60 s` (`12.2–13.2 s`) | `13.13 s` (`12.7–13.6 s`) | **`7.81 s`** (`7.72–7.87 s`, **-39.8%**) |
| `hot4-grow` ext4 (32 agents, 12,800 edits, 4 files, 3,200 vers/file) | `20.77 s` (`17.6–26.7 s`) | `17.61 s` (`17.3–18.1 s`) | `17.47 s` (`17.1–17.9 s`) | **`12.80 s`** (`12.71–12.89 s`, **-38.4%**) |
| `hot-replace` btrfs (32 agents, 2,048 equal-line-count edits, 4 files, 512 vers/file, `0` wrong/markers) | `4.35 s` (`4.30–4.38 s`) | `4.35 s` (`4.34–4.38 s`) | `4.41 s` (`4.30–4.61 s`) | **`4.46 s`** (`4.38–4.57 s`, **+2.5%**) |

#### Known Issue 7, Undo, `git`, Editors, and Regression Checks (`old-reads`)

| Check | `fb19db0` (`2 s`) | `fb19db0` (`10 s` / `60 s`) | **Clock-free (`old-reads`)** |
|---|---|---|---|
| `ki7-single` (`0.1 s` gap: single-thread adds line, re-reads, replaces twice) | **FAIL** (`MINE 0`, `MINE 1` both stay) | **FAIL** | **PASS** (`MINE 2` only — fixes KI7 for single-thread tools!) |
| `ki7-single` (`5.0 s` gap) | PASS (`MINE 2`) | **FAIL** | **PASS** (`MINE 2` only) |
| `ki7-pool` (`0.1 s` gap: 1 agent in 8-thread pool replaces own new line) | triggered (`MINE 0, 1, 2` stay) | triggered (`MINE 0, 1, 2` stay) | triggered (`MINE 0, 1, 2` stay) |
| `ki7-pool` (`5.0 s` gap: 1 agent in 8-thread pool replaces own new line) | clean (`MINE 2` only) | triggered (`MINE 0, 1, 2` stay) | triggered (`MINE 0, 1, 2` stay) |
| `undo-checkout` (explicit undo + `git checkout -- f`) | ok | ok | **ok** (ext4 & btrfs) |
| `test/git.sh` / `test/editors.sh` / `test/answered.py` | ok | ok | **8/8, 26/26, 13/13+skip (btrfs)** |
| `RUNS=2000 cargo test --release` + `tests/cli.rs` + `sim::check::pairs` | 144 + 6 + pairs | — | **148/148 + 6/6 + pairs ok** (4 new tests fail before fix) |
| `--features checked` (`claude-1000` + `hot4`) | — | — | **`0` `" CHECK "` mismatches** (`LOST=0`) |
| `hammer` auto-`RLIMIT_NOFILE` from soft=1024 + `test/pool.sh` (all 7 suites incl. `claude-1000`) | — | — | **7/7 clean** (`377 edits/s` at soft=1024; 7 lines persisted in `pool.log`) |

### 7.4 Plain Assessment of the Trade-Off
No clock value solves both Known Issue 5 and Known Issue 7 for a shared-pool multi-agent process (Claude Code), because **one pool agent adding a line, re-reading, and replacing that newly-added line produces the exact same kernel event stream as two pool agents reading the earlier version and each adding a line at the same spot**:
- Any clock cutoff (`2 s`, `10 s`, `60 s`) **silently loses peer edits** once queueing or agent think-time crosses the cutoff.
- The **clock-free rule** eliminates silent edit loss at any read-to-save gap up to `KEEP` (10 min) (`0` lost at `1 s, 5 s, 30 s, 120 s` and `claude 1000/500`), **eliminates Known Issue 7 entirely for single-threaded tools** (even at `0.1 s`!), preserves explicit undo and `git checkout`, and is **38–40% faster** on growing hot files (`+2.5%` on worst-case constant-line-count hot files).
- Its one remaining trade-off is strictly limited to **multi-thread/pool processes**: if a single agent in a shared pool adds a new line, re-reads, and immediately replaces that exact newly-added line (without editing a pre-existing line or preserving peer edits), both the old and new line remain visible in the file for as long as the pre-addition version stays in history (`KEEP` = 10 min) rather than silently dropping edits. Because keeping an extra visible line is strictly safer than silently deleting a peer's edit, the clock-free rule is the right default.
