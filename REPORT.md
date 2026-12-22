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

