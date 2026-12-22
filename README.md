# swarmd

swarmd lets many coding agents edit one ordinary folder at the same time without overwriting each other. It runs in the background on Linux. Your agents need no hooks, no worktrees, and no instructions: they open and save files as usual.

> [!WARNING]
> This is early software. It runs as root and briefly pauses every file open in the folder it watches. Use it on a project that's in git.

## Get started

You need Linux, btrfs, and Rust 1.85 or later. swarmd is tested on Linux 6.18 and 7.3. It also works on ext4 in tests, but btrfs is what gets the attention for now.

```sh
cargo build --release
sudo ./target/release/swarmd watch /path/to/project
```

Then start your agents in `/path/to/project`: Claude Code, Codex, a formatter, a script, or all of them together. Stop swarmd with Ctrl-C. The folder is still an ordinary folder.

To keep it running in the background, install the systemd unit:

```sh
sudo install target/release/swarmd /usr/local/bin/
sudo cp service/swarmd@.service /etc/systemd/system/
sudo systemctl enable --now "swarmd@$(systemd-escape --path /path/to/project)"
```

## What happens when two agents edit one file

Say two agents read `app.js`, and both save it a second later. In a plain folder the second save erases the first. swarmd knows which version each agent started from, so it merges the two and puts the result back:

| The two agents | You get |
|---|---|
| Changed different lines | Both changes |
| Added something at the same place | Both additions |
| One edited, the other reformatted the whole file | The edit, in the new format (JS/TS, Rust, Go, C-family, and JSON) |
| Changed the same line differently | Conflict markers in the file, and a copy of the second save in `.swarm/` |
| One undid its own edit, or ran `git checkout` | The undo wins |

swarmd merges text, not meaning. Two changes that merge cleanly can still be wrong together, so keep running your tests.

It leaves `.git`, `node_modules`, `target`, and similar folders alone, and skips binary files and files over 8 MB.

## How well it works

Edits lost on btrfs:

| Test | Plain folder | swarmd |
|---|---:|---:|
| 4 formatters, ESLint, renames, and 12 writers on 13 files | 37 of 144 | 0 of 144 |
| 32 writers on 4 files | 3,808 of 8,960 | 0 of 22,400 |
| 24 Claude Code or Codex agents rewriting parts of Express, 6 runs | 16 of 546 | 0 of 546 |
| 10,000 simulated agents, one save every 15 seconds | 17 of 30,000 | 0 of 1,636,651 |
| 10,000 simulated agents saving at the same instant | 14,053 of 20,000 | 4 of 120,000 |

The 4 losses in the last row all came from one run, and the cause isn't known yet.

What it costs you:

- **Time:** about 0.015 ms per file you open. Searching a whole project with `rg` takes 5 to 10% longer.
- **Memory:** about 10 MB with 24 agents, and 1.3 GB with 10,000.

If agents rarely touch the same file, a plain folder is often fine too. swarmd is for the times they do.

[docs/DESIGN.md](docs/DESIGN.md) explains how it works, and lists every measurement and known gap.

## Run the tests

The first command needs no root and takes a few seconds. It includes thousands of random edits, delivered late and out of order.

```sh
cargo test --release
```

The others start a real daemon with `sudo`, and wipe their own folders inside the scratch folder you give them:

```sh
test/soak.sh /scratch 3 5                   # 12 ways of saving, 3 rounds, 5 at a time
test/prepare-express.sh                     # fetch a real project into proj/ (needs npm)
test/tools.sh proj/express-big /scratch 3   # formatters, linters, and scripts all at once
test/crowd.sh /scratch 10000 2500 0 2 5     # 10,000 agents at the same instant
test/endure.sh /scratch 10000 2500 480 15   # 8 hours
```

`test/agents/` runs the same job with real Claude Code or Codex agents in four ways: one agent, a worktree each, a plain shared folder, and swarmd. It uses your login and your usage.

## Find your way around

| Path | What's there |
|---|---|
| `src/daemon.rs` | The daemon: who opened what, which version a save came from, and merging |
| `src/layout.rs` | Merging as code, so that formatting doesn't cause conflicts |
| `src/sim.rs` | The random test |
| `test/` | Stress tests, and the comparison with real agents |
| `service/` | The systemd unit, and an optional helper that has an agent resolve conflicts |
