# Ten sessions, one project

Ten separate Claude Code sessions start at the same moment and each add one feature to [marked](https://github.com/markedjs/marked), a Markdown parser. They aren't told about each other. Nearly every feature has to change the same nine files in `src/`, so this is a hard case for sharing a folder, picked on purpose.

`prompt.md` is the prompt, `features.mjs` has the ten features and their hidden tests. The setups:

| Setup | Folder | swarmd |
|---|---|---|
| `plain` | one for all | only writes down the saves |
| `swarmd` | one for all | merges |
| `swarmd-skill` | one for all | merges, and the skill is installed. The prompts don't mention it |
| `worktrees` | a git worktree each | no. An eleventh session merges the ten branches (`merge.md`) |

```bash
BATCH=mine LINT=1 bash run.sh plain   # needs Linux, btrfs, sudo, Node 24 or newer, and a Claude Code login
```

`LINT=1` adds marked's own `npm run lint`, which is `eslint --fix`, to the project and to the last line of the prompt.

## The same changes again, without agents

`replay.sh` plays the ten changes of a finished `worktrees` run into one folder many times. Each change is made by a program of its own that reads a file, puts its change in, waits, and saves the whole file. It counts whose lines are still there at the end. `THEN` is a command that each program runs when it's done, such as a formatter.

```bash
bash extract.sh ~/bench-runs/mine/<run> ~/changes
bash replay.sh ~/changes plain 3000 300 8   # all start within 3000 ms, 300 ms from read to save, 8 times
```
