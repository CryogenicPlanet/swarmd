# A line changed right after it was added (port of `replace-lines`)

An agent that added a line and changed it within 2 s kept both. `test/busy.py`: 10 of 20 doubled
before, 0 of 20 after. The rule and its limits are in the commit; the longer list of what failed
on 3f48d63 is in the `replace-lines` report.

Still wrong:

- **One process reads a text twice, saves once, then changes that line within 2 s:** both lines
  can stay. `busy.py` with a second read per save: 6 of 20 (10 before). Kept, because telling it
  apart risks a peer's line.
- `check::changes` (ignored) fails on two scripts: the daemon two saves or more behind while a
  peer writes in place, 726 and 14 of 4,000 sampled schedules.
- `changes_report`, 24,000 runs each: 132 wrong with one read per save, 494 with sometimes two;
  no line lost in either.

Cost, `bench`, cross-checks off, three runs each on a shared machine: per save 37 to 43 us
(before: 42 to 48), from the head 18 to 21 (29 to 34), **stale 221 to 260 (163 to 185)**.

---


---

## Handover

### The seven fixes: all ported

All are in `18887b6` (the hammer style is `2435ffb`). The tree at the tip is the tree of
`245958d`, plus this report.

| Fix | Failing test without it | Ported |
| --- | --- | --- |
| A line added and then changed within 2 s stays twice | `replacing_a_line_you_just_added`; `busy.py` "changed at once" | yes |
| A second save from memory | `changing_your_line_from_memory` | yes |
| The same after a child tool's save | `replacing_a_line_your_tool_added` | yes |
| A save that changes nothing uses up its read | `a_save_that_changed_nothing_used_its_read` | yes, as `Version.used` |
| A save filed early takes the wrong start time | `written_again_before_the_rename_is_heard_of` | yes, by the `began` already on `fixes` (mine dropped) |
| An old text from one who read newer removes unseen lines | `an_old_text_from_one_who_read_newer` | yes |
| A read files the second rename save before the first | `second_save_read_before_the_first_is_named`, `own_second_save_read_before_it_is_named` | yes |

Plus `another_agent_of_the_process_saving_leaves_your_read`, for the mistake I made on the way.
"Fails without it" was checked on `replace-lines` by taking each fix out. It was **not** repeated
on the port, except `busy.py` (10 of 20 before, 0 of 20 after).

### Worse than before the port: overload, one process

`swarmd hammer <dir> 32 600 4 rename` with `PAUSE_MS=1`, 19,200 saves, daemon over a minute
behind. 32 agents are threads of one process. Same machine, normal build:

| | doubled lines | finished within 90 s |
| --- | --- | --- |
| before the port (`a3f115d` plus later `fixes`) | 17 to 42 (4 runs) | 4 of 4 |
| with it | 113 to 211 (3 runs) | 1 of 3 |

The run that finished lost nothing. At 9,600 saves both were identical over 3 runs: 0 lost,
0 doubled, about 9 s behind. My unproven reading: a save gets credited to the wrong version, so a
read is used up that was not. `8cb1e38` (wip, reverted) applies the rule only when every earlier
recent read is used up. It breaks `busy.py` "changed at once" (5 of 20), so do not take it as is,
and its overload numbers were never measured.

### Checks

On the tip's tree (`245958d`):

- `cargo test --release`, with and without `--features checked`: 125 passed, 5 ignored; CLI 6.
- With `checked`: `flat.sh` 0 lost, 0 doubled (2,560 and 1,280 edits); `busy.py` passed; no
  `CHECK` line in over 10,000 checks (those long runs did not finish, so their losses mean nothing).

Only on earlier trees of the port:

- Merge `7dbe532`: `table.sh` 480 of 480, `held.py`, `copied.py`, `noted.py` passed.
- Before the last two merges: `soak.sh` (5 rounds of `edit`, `edit-few`; 2 of all styles) 0 lost,
  0 doubled; `flat.sh`, `stall.sh`, `editors.sh` 26 of 26, `git.sh`, `ugly.sh` as written.
- First port, before `9497494`: `RUNS=4000` sim 81 passed; `check::changes` two known scripts fail.

Not run on the tip: `soak.sh`, `stall.sh`, `editors.sh`, `git.sh`, `table.sh`, `held.py`,
`copied.py`, `noted.py`, `ugly.sh`, `RUNS=4000`. Not run at all: `disk.sh`, `endure.sh`.

### Left to do, in order

1. Merge main `c2da8a0`.
2. Decide on the overload doubling above. Measure the same load on the merged tree first.
3. Run the checks listed as not run.

### Outputs left on the test machine

All under `~/swarmd-astra-bugs/local/`: `port.log` (the full list), `big.log` and the `ab.sh`
script that makes it (overload comparison), `abc.log` (9,600 saves; its `nouse` and `nowrote`
rows are invalid, those builds failed), `bench.log`, `rep.log` (random writers). Nothing of mine
is still running.
