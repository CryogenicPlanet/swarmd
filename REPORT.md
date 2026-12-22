# `perf-next` Performance Report — Merge Thread (`Core`)

Branch `perf-next` stacked on the merge of `tools-live` (`b06ea15`) and `lines` (`f17fed8`), base commit `7010599`.
Target: the `Core` merge thread (`~133 µs/save` under saturated load on the 12-CPU Linux workstation, `GAP_MS=0 PAUSE_MS=0 hammer 64 160 200 mixed`, 10,240 saves/run).

---

## 0. Baseline Profile of `Core` (`7010599`, `tools-live` + `lines`) Before Changes

Uninstrumented baseline on the 12-CPU Linux workstation (`~/heavy.lock`, load `6.60 → 6.60`, `GAP_MS=0 PAUSE_MS=0 hammer 64 160 200 mixed`, 10,240 saves):
- `edits=10240`, `rate=13,969/s`, `behind=783ms`, `Core=132.56 µs/save` (`user=1,020 ms`, `sys=320 ms` → **76.1% user / 23.9% kernel**), `gate=65.49 µs/save`, `tot=211.94 µs/save`, `LOST=0`, `dup=0`.

### User + Kernel Phase Split (`prof2-ml`, vDSO `Instant::now()` timers, ~20 ns/probe)

Run on the same 12-CPU Linux workstation (`load=6.60 → 11.52`, `edits=10,240`, `Core=142.03 µs/save` = `1,454.41 ms`, `user=1,050 ms`, `sys=400 ms` = 27.6% sys; `8,596` calls to `three`/`put`, avg `q.len()=44.7`, avg `from.len()=22.1`, avg `body.len()=5,133 B`):

#### Top-level events on `Core`

| Bucket | Calls | Total (ms) | µs/call | µs/save | % of Core |
|---|---:|---:|---:|---:|---:|
| `ev_closed` (includes `save`/`merge`/`three`/`put`) | 10,243 | 1,460.48 | 142.58 | 142.62 | ~100%* |
| `ev_moved` (`moved_held_take` = 49.91 ms / 4.87 µs/save) | 13,718 | 62.34 | 4.54 | 6.09 | 4.3% |
| `ev_opened` | 15,531 | 11.25 | 0.72 | 1.10 | 0.8% |
| `sweep` + `stats_pub` | 2 | 1.42 | 707.1 | 0.14 | 0.1% |

*\*Wall-clock timers slightly exceed thread CPU (`1,454.41 ms`) due to kernel blocking/mutex waits in `put_parent_of`, `put_rename_exch`, and `moved_held_take`.*

#### Inside `Core::merge` (`10,242` calls; `8,596` went to `three` + `put`)

| Phase | Calls | Total (ms) | µs/call | µs/save | % of Core |
|---|---:|---:|---:|---:|---:|
| **`merge_infer` (total)** | **10,242** | **499.41** | **48.76** | **48.77** | **34.3%** |
| ↳ `infer_ranked_apart` (`ranked()` loop: `apart_by_text` / `lines::lines` / `apart`) | 3,364 | **340.62** | **101.25** | **33.26** | **23.4%** |
| ↳ `infer_seen` (walking `q` for `reads.seen_pid`) | 10,242 | 69.11 | 6.75 | 6.75 | 4.8% |
| ↳ `infer_exact` (`lines::insertion` + `count()` check) | 9,794 | 29.91 | 3.05 | 2.92 | 2.1% |
| ↳ `infer_settled` (`lines::settled`) | 3,423 | 28.65 | 8.37 | 2.80 | 2.0% |
| ↳ `infer_pick` (`pick` + `used_up` + fallback + `opened` check) | 10,242 | 19.19 | 1.87 | 1.87 | 1.3% |
| ↳ `infer_undone` (exact-match undo scan) | 10,242 | 4.10 | 0.40 | 0.40 | 0.3% |
| ↳ `infer_ranked_cost` (`lines::cost` on top-3) | 3,364 | 1.49 | 0.44 | 0.15 | 0.1% |
| **`merge_three` (total)** | **8,596** | **433.11** | **50.38** | **42.30** | **29.8%** |
| ↳ `three_add_line` (`lines::add_line`) | 8,596 | **262.79** | **30.57** | **25.66** | **18.1%** |
| ↳ `three_balanced` (`layout::balanced`) | 8,596 | **121.30** | **14.11** | **11.85** | **8.3%** |
| ↳ `note_total` (inside `three` + `Ev::Closed`; `note_write` = 20.99 ms) | 12,857 | 40.44 | 3.15 | 3.95 | 2.8% |
| ↳ `three_line_merge` (`diffy`) | 0 | 0.00 | — | 0.00 | 0.0% |
| **`put_total`** (broken down below) | **8,596** | **416.66** | **48.47** | **40.69** | **28.6%** |
| `merge_push` | 10,242 | 14.44 | 1.41 | 1.41 | 1.0% |
| `merge_stamp` (`crate::stamp(&p)`) | 10,242 | 12.66 | 1.24 | 1.24 | 0.9% |

`infer` path counts: `single = 448` (4.4%), `exact = 6,371` (62.2%), `settled = 59` (0.6%), `ranked = 3,364` (32.8%).

#### Inside `Core::put` (`8,596` puts; kernel + bookkeeping breakdown)

| Step in `put` | Total (ms) | µs/put | µs/save | % of Core |
|---|---:|---:|---:|---:|
| `put_parent_of` (`openat` + `fstat` dev check on parent dir) | 69.93 | 8.13 | 6.83 | 4.8% |
| `put_openat_new` (`openat(O_CREAT\|O_EXCL)` in `.git/swarmd/new`) | 66.18 | 7.70 | 6.46 | 4.6% |
| `put_rename_exch` (`renameat2(RENAME_EXCHANGE)`) | 56.93 | 6.62 | 5.56 | 3.9% |
| `put_rename_norep` (`renameat2(RENAME_NOREPLACE)` `new/` → `.git/swarmd/`) | 46.16 | 5.37 | 4.51 | 3.2% |
| `put_write_new` (`write_all` staging body) | 37.66 | 4.38 | 3.68 | 2.6% |
| `put_shard_mark` (2 × `fanotify_mark`) | 31.05 | 3.61 | 3.03 | 2.1% |
| `put_fchown` | 20.45 | 2.38 | 2.00 | 1.4% |
| `put_push_book` (`push` + `swaps`/`left` counters) | 16.53 | 1.92 | 1.61 | 1.1% |
| `put_drop_dir` (`close` parent dir fd) | 12.57 | 1.46 | 1.23 | 0.9% |
| `put_fstatat_old` (`fstatat` target `p` before staging) | 10.87 | 1.26 | 1.06 | 0.7% |
| `put_fstatat_disp` (`fstatat` displaced file in `.git/swarmd`) | 10.85 | 1.26 | 1.06 | 0.7% |
| `put_fchmod` | 10.26 | 1.19 | 1.00 | 0.7% |
| `put_close_tmp` (`close` staging tmp fd) | 9.32 | 1.08 | 0.91 | 0.6% |
| `put_tmp_meta` (`statx` on `tmp` for `stamp`) | 7.42 | 0.86 | 0.72 | 0.5% |
| `put_held_disp` (`held.lock().release` + `displaced.insert`) | 5.43 | 0.63 | 0.53 | 0.4% |

### Ideas Explicitly Kept Out (Safety Over Speed)

- **Cached directory FDs (`put_parent_of`, 6.83 µs/save)**: dropped. If a folder is renamed or replaced before `Core` processes the inotify event, putting into a cached directory FD would silently write into a folder no longer in the tree; re-verifying the path on every put removes the savings.
- **Reusing `merge()`'s `statx` in `put()` (`put_fstatat_old`, 1.06 µs/save)**: dropped. The fresh `fstatat_nofollow` right before staging checks the live inode/mode/owner/regular-file status right before the swap and is only ~1 µs/save.
- **Removing the second `renameat2` (`put_rename_norep`, 4.51 µs/save)**: kept. Exchanging directly with unwatched `.git/swarmd/new` would move any concurrent unmarked file (e.g. from an agent's temp+rename) out of watched directories and reopen the `FAN_OPEN_PERM` race on displaced files.

### Ordered Attack Plan (Largest Safe Parts First)

1. **Step 1 — `three_add_line` + `three_balanced` (`37.51 µs/save`, 26.4% of Core)**:
   - Skip shared prefix/suffix in `lines::add_line` instead of walking unchanged lines from both ends, and replace the four conflict-marker `str::contains` scans with a single stride-7 pass.
   - Add `layout::line_preserves_balance` so single-line insertions that cannot alter bracket/string/comment balance avoid rescanning the entire file in `layout::balanced`.
2. **Step 2 — `infer_ranked_apart` (`33.26 µs/save`, 23.4% of Core)**:
   - Visit `ranked()` candidates in ascending `(count_diff, Reverse(i))` order so `c[2]` tightens early and breaks out of the loop without hashing distant versions.
   - Return immediately from `apart_by_text` when one differing slice is empty (`count(a) + count(b)`), and replace SipHash-1-3 in `lines::lines` (ranking-only) with a fast 64-bit word hash.
3. **Step 3 — `put_fchmod` / `put_fchown` (`3.00 µs/save`, 2.1% of Core)** and **`moved_held_take` / `infer_seen`** (measure after Steps 1 & 2 via a fresh profile).
