# swarmd

![swarmd. Many coding agents. One folder. Nobody overwrites anybody. A swarm of characters flows into one file, a line for each agent.](docs/art/title.png)

swarmd lets many coding agents edit one ordinary folder at the same time without overwriting each other. It runs in the background on Linux. Your agents need no hooks, no worktrees, and no instructions: they open and save files as usual.

> [!WARNING]
> This is early software. It runs as root and briefly pauses every file open in the folder it watches. Use it on a project that's in git.

## Get started

You need Linux, btrfs, and Rust 1.85 or later. swarmd is tested on Linux 6.18 and 7.3. It also works on ext4 in tests, but btrfs is what gets the attention for now.

```sh
cargo build --release
sudo ./target/release/swarmd watch /path/to/project
```

swarmd only runs in git projects. Anywhere else it stays off and tells you to run `git init` first. It keeps its own files in `.git/swarmd/`, so git never lists or commits them.

Then start your agents in `/path/to/project`: Claude Code, Codex, a formatter, a script, or all of them together. Stop swarmd with Ctrl-C. The folder is still an ordinary folder.

Agents don't need to know about swarmd. If you want them to split work more freely, copy the skill into your project:

```sh
mkdir -p .claude/skills && cp -r /path/to/swarmd/skill/swarmd .claude/skills/
```

It tells Claude Code that subagents can edit the same files at the same time, without worktrees.

## Run in the background

On a systemd machine, start with a release build from a checkout you trust.

```sh
./target/release/swarmd on /path/to/project
swarmd status
swarmd log -f /path/to/project
swarmd off /path/to/project
```

`on` asks for sudo, installs this build in `/usr/local/bin` and adds the
systemd template if missing. The Arch package already supplies both files.
The service starts now and at boot. `off` stops that folder's service and
disables it at boot. Stop a foreground `watch` with Ctrl-C before using `on`.

Omit the directory to use the current folder. `swarmd log` reads the current
log and prints merges and conflicts with the file name and local time.
Use `-f` to keep watching as agents save. Ctrl-C stops the log viewer.

## What happens when two agents edit one file

Say two agents read `app.js`, and both save it a second later. In a plain folder the second save erases the first. swarmd knows which version each agent started from, so it merges the two and puts the result back.

![Three agents read one file and save it one after the other. In a plain folder one of the three edits is left. With swarmd all three are.](docs/art/how.svg)

| The two agents | You get |
|---|---|
| Changed different lines | Both changes |
| Added something at the same place | Both additions |
| One edited, the other reformatted the whole file | The edit, in the new format (JS/TS, Rust, Go, C-family, and JSON) |
| Changed the same line differently | Conflict markers in the file, and a copy of the second save in `.git/swarmd/`. Sub-agents of one program can miss this, see [known gaps](docs/DESIGN.md#known-gaps) |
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
- **Memory:** about 10 MB with 24 agents, 60 MB for 40,000 files when nothing happens, and 435 MB with 10,000 agents on them.

If agents rarely touch the same file, a plain folder is often fine too. swarmd is for the times they do.

[docs/DESIGN.md](docs/DESIGN.md) explains how it works, and lists every measurement and known gap.

## See it work

Twelve small scripts fill in one file, once in a plain folder and once in a folder that swarmd watches. It takes about 10 seconds and needs `sudo`:

```sh
python3 test/demo.py ./target/release/swarmd
```

In our runs the plain folder kept 2 of the 12 edits, and swarmd kept all 12.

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
| `src/cli.rs`, `src/doctor.rs`, `src/stats.rs` | Service commands, diagnostics and activity reports |
| `src/daemon.rs` | The daemon: who opened what, which version a save came from, and merging |
| `src/layout.rs` | Merging as code, so that formatting doesn't cause conflicts |
| `src/sim.rs` | The random test |
| `test/` | Stress tests, and the comparison with real agents |
| `service/` | The systemd unit, and an optional helper that has an agent resolve conflicts |

## Run on exe.dev

Keep one project on one persistent VM. Run all agents in that folder.
[Set up swarmd on exe.dev](docs/EXE-DEV.md) and use SSH from your laptop
to start the watch, follow the log and stop it.

## Omarchy 4

Build and install the local Arch package from this checkout with `(cd omarchy && makepkg -si)`.
It ships the CLI, the systemd unit and an optional plugin. To add the plugin to the bar:

```sh
plugins="${XDG_CONFIG_HOME:?}/omarchy/plugins"
mkdir -p "$plugins"
cp -r /usr/share/swarmd/swarmd.panel "$plugins/"
omarchy plugin validate "$plugins/swarmd.panel"
omarchy plugin enable swarmd.panel --section right
```

Merge the entry in [omarchy-menu.jsonc](omarchy/omarchy-menu.jsonc) into the top-level
object in `$XDG_CONFIG_HOME/omarchy/extensions/omarchy-menu.jsonc`.
Choose **Swarm this folder** with a terminal
or Files focused and confirm the folder in the new terminal.

Click the branch icon for folders, today's counts and recent merges and conflicts.
A red **!** means a conflict occurred today, even if you resolved it.
A question mark means a watch is down or statistics are missing.
The panel reads `swarmd status --json` every two seconds when open and less often
when closed. Each switch runs `swarmd on` or `off` in a terminal so sudo can ask
for a password. The switch changes when the next status check sees the result.
Foreground watches have a disabled switch. Stop them with Ctrl-C in their terminal.

## Check a swarm

Run `swarmd status` to see which folders are up, how much memory each daemon
uses and how many agents have saved in the last minute. Each writer process
counts as one agent, so a formatter counts too. Saves count writes to tracked
text files, including temporary files. Merges and conflicts count decisions
the daemon made today, even after someone fixes a conflict.

`swarmd status --json` returns a `folders` list. Each folder has an absolute
`path` and three flags. `up` means the daemon is running, `managed` means
systemd runs it and `enabled` means it starts at boot. The list includes
`agents`, `saves`, `merges`, `conflicts`, `memory_bytes` and the last 20
`events` today, oldest first. If `reporting` is false, the service has no
current counters. This can happen with older builds.

The daemon publishes folder names, counters and recent file names in
`/run/swarmd/`, readable by local users. Totals reset at local midnight or
reboot. Stopped folders stay listed until you delete them or reboot.
Stopping a daemon can lose the last second of counts.

## Check a folder

Run `swarmd doctor` inside the folder you want to watch. It checks folder
access, the filesystem, fanotify and inotify. It prints the open file and
watch limits and suggests fixes. It leaves files and settings alone.

A failed folder or notification check gives a nonzero exit code. If fanotify
reports permission denied, try `sudo swarmd doctor` on the host. Run it
under the same limits as `watch` when checking a large project.

## Docker

Build the [small image](docker/Dockerfile) with `docker build -f docker/Dockerfile -t swarmd:local .`. It contains a static swarmd binary and an Alpine shell. Use a Linux bind mount so every agent edits the same files.

[Choose a Compose example](docker/README.md) for a daemon on the host, a sidecar or one container for everything. Only the daemon needs extra rights: `CAP_SYS_ADMIN` to pause file opens, and `CAP_SYS_PTRACE` to see whether a program still has a file open. A sidecar also needs `pid: host` so it can identify writers outside its container.
