# swarmd

swarmd lets many coding agents edit one ordinary folder at the same time without
overwriting each other. It runs in the background. Agents need no hooks, no worktrees and
no instructions.

> [!WARNING]
> Early software. It runs as root and pauses every file open in the folder it watches.
> Use it on a project that is in git.

## Requirements

- Linux with fanotify permission events. Tested on 6.18 and 7.3.
- btrfs. ext4 works in tests but is not the focus yet.
- Rust 1.85 or later, to build.

## Run it

```sh
cargo build --release
sudo ./target/release/swarmd watch /path/to/project
```

Start your agents in `/path/to/project` as usual. Stop swarmd with Ctrl-C; the folder is
still an ordinary folder.

swarmd keeps its log, and a copy of any save it could not merge, in `.swarm/` inside the
project. It does not touch `.git`, `node_modules`, `target` and similar folders.

## What happens when two agents edit one file

| Case | Result |
|---|---|
| Different lines | Both edits are kept |
| Two additions at the same place | Both are kept |
| A formatter restyles the file under an edit | The edit is re-applied to the restyled code (JS/TS, Rust, Go, C-family, JSON) |
| Different edits to the same line | Conflict markers in the file |
| An agent undoes its own edit, or `git checkout` | The undo wins |

swarmd merges text. Two edits that merge cleanly can still be wrong together, so run your
tests.

## How well it works

Edits lost on btrfs:

| Test | Plain folder | swarmd |
|---|---:|---:|
| 24 real Claude Code or Codex agents, 6 runs | 16 of 546 | 0 of 546 |
| 32 writers on 4 files | 3,808 of 8,960 | 0 of 22,400 |
| 10,000 agents, one save every 15 s, 12 minutes | 17 of 30,000 | 0 of 400,000 |
| 10,000 agents saving at the same instant | 14,053 of 20,000 | 4 of 120,000 |

Opening a file takes about 0.015 ms longer. swarmd used 10 MB of memory with 24 agents and
1.4 GB with 10,000. See [docs/DESIGN.md](docs/DESIGN.md) for how it works, all
measurements and the known gaps.

## Test it

```sh
cargo test                  # merge rules, no root needed
test/soak.sh /scratch 3 5   # 12 ways of saving, 3 rounds, 5 at a time
test/crowd.sh /scratch 10000 2500 0 2 5   # 10,000 agents at once
test/endure.sh /scratch 10000 2500 480 15 # 8 hours
```

The scripts use `sudo` to start the daemon and wipe their own folders inside the scratch
folder you give them. Use one on the filesystem you want to test.
