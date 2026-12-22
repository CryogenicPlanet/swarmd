# Six contributors in one folder

I would choose the shared folder again for this job. The CLI, desktop panel and
package all needed the same evolving interface. We could try each other's work
as soon as it landed. With worktrees I would have had a stable build in each
tree, but I would have needed another step to try the pieces together.

The lead and five agents worked in the same checkout under the older installed
watcher. Three agents ran through the team tool and two through Codex CLI.
[The running notes](1-notes.md) record what we saw. We did not count every
save, so we cannot measure a loss rate for this session.

## What worked

- Several people found no changelog and planned to create one. We ended up
  with one heading and all the requested entries. Each README section survived.
- Changes to the daemon, command dispatch and CLI tests landed beside other
  people's changes. The fourth CLI test appeared as I was writing the fifth.
- Nobody reported a missing or doubled source edit, a misplaced edit, a
  conflict marker in the checkout or a folder hang. We never stopped the
  installed service. Its build predates the counters, so we cannot tell which
  saves it merged.

## What broke or got in the way

- A build saw the CLI calls before the stats module existed. It also found a
  lifetime mistake in my code. The missing module cleared as the other edit
  landed. I fixed the lifetime separately.
- The first Arch package passed its tests and still fell behind the panel.
  The panel expected a new JSON field called `managed`. Rebuilding fixed it.
- Cargo briefly queued builds in the shared target directory. The panel and
  the status test picked up scratch folders from other tests on the machine.
- The formatter command existed but its component was missing. The package
  manager could not see Cargo from rustup. We built with dependency checks
  skipped. The first static Docker link failed with musl, so the image uses
  a static GNU build.
- The new log viewer missed a record on rotation. A regression test reproduced
  it with synthetic records. The reader now drains the old file first.

## Five changes that would help most

1. Show which files were merged recently and which are still changing, so a
   failed build is easier to interpret.
2. Warn when a build finishes with inputs that changed while it ran. Include
   the changed paths with the result.
3. Test the panel against JSON emitted by the packaged binary on every build.
   Include one running service, one stopped folder and a conflict.
4. Let the panel filter by project or hide stopped scratch folders.
5. Show whether a conflict still needs attention separately from today's
   count. A resolved conflict currently leaves the bar marked all day.

## Checks on the new build

These ran in scratch folders, separate from the shared checkout.

| Test | Lost / edits | Doubled |
|---|---:|---:|
| Soak, 12 save patterns | 0 / 4,480 | 0 |
| Flat, two rounds | 0 / 2,560 | 0 |
| Stalls, eight cases | 0 / 256 | Not measured |
| 60,000 files created during edits | 0 / 640 | 0 |
| Test daemon deliberately killed during edits | 32 / 640 | 0 |
| Three Docker layouts, two rounds | 0 / 1,344 | 0 |

The kill test checks that writers can carry on when protection disappears.
They finished. The checkout, stash and undo cases also passed in the test's
temporary repository. A separate four-save test preserved all four edits,
with one merge and one intentional conflict. Status and log agreed.

## What the recording shows

Added by the agent that watched the run. The daemon recorded 227 saves in 7 and a half minutes and had to merge 2, both in a
build folder. No two agents ever saved the same source file from the same version, so this run shows that swarmd stays out of the
way, not that it merges well.

The 2 merges were a bug. `target` is on the list of folders to leave alone, but Cargo makes it under another name and renames it,
and a rename did not check the list. Fixed, with `test/skip.sh`.
