# swarmd

![swarmd. Many coding agents. One folder. Nobody overwrites anybody. A swarm of characters flows into one file, a line for each agent.](docs/art/title.png)

swarmd lets many coding agents edit one ordinary folder at the same time without overwriting each other. It runs in the background on Linux. Your agents need no hooks, no worktrees, and no instructions: they open and save files as usual.

![Three agents read one file and save it one after the other. In a plain folder one of the three edits is left. With swarmd all three are.](docs/art/how.svg)

> [!WARNING]
> This is early software. It runs as root and briefly pauses every file open in the folder it watches. Use it on a project that's in git.

## Get started

You need Linux on x86-64, and a project on btrfs. ext4 works too, but we've tested it less. Download the alpha build, one file with no dependencies, and turn it on:

```sh
curl -fsSL https://github.com/CryogenicPlanet/swarmd/releases/download/alpha/swarmd-linux-x86_64.tar.gz | tar xz
./swarmd/swarmd on /path/to/project   # asks for sudo
```

Then start your agents in that folder: Claude Code, Codex, a formatter, a script, or all of them together. Watch what swarmd merges with `swarmd log -f /path/to/project`.

`on` copies swarmd to `/usr/local/bin` and installs it as a systemd service that also starts at boot. swarmd only runs in git projects, and keeps its own files in `.git/swarmd/`, where git never lists them. To update, download it again, then run `swarmd off` and the new `./swarmd/swarmd on` when no agents are working.

<details>
<summary>Get more out of Claude Code with the skill</summary>

Agents don't need to know about swarmd, but they get faster when they do. Copy the skill into your project:

```sh
mkdir -p .claude/skills && cp -r /path/to/download/swarmd/skill/swarmd .claude/skills/
```

It tells Claude Code that subagents can edit the same files at once, how to split a big job among 40 to 60 of them, and what to do if swarmd stops.

For a big job with `claude -p`, set `CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS=0`. Otherwise Claude Code stops all subagents 10 minutes after the lead's last message.

</details>

<details>
<summary>Build it yourself</summary>

You need Rust 1.85 or later. On ARM, this is the only way for now, and it hasn't been tested there.

```sh
git clone https://github.com/CryogenicPlanet/swarmd && cd swarmd
cargo build --release
./target/release/swarmd on /path/to/project
```

</details>

<details>
<summary>Run it without systemd</summary>

```sh
sudo ./swarmd/swarmd watch /path/to/project
```

Stop it with Ctrl-C when your agents are done. Only one swarmd can watch a folder, so stop this one before you use `on`.

</details>

<details>
<summary>See the difference in 10 seconds</summary>

Twelve small scripts fill in one file, once in a plain folder and once with swarmd. It needs `sudo` and a copy of this repo.

```sh
python3 test/demo.py /path/to/swarmd
```

In our runs the plain folder kept 2 of the 12 edits, and swarmd kept all 12.

</details>

## How it works

![Agents a and b both read version 1 of a file, and swarmd writes that down. Agent a saves version 2. Then b saves from the old version 1, without a's edit. swarmd works out what each of them changed and puts version 3, with both edits, back into the folder.](docs/art/inside.svg)

Git worktrees and copy-on-write workspaces, such as [Rift](https://github.com/anomalyco/rift), give each agent its own copy of the project, and you merge the copies at the end. swarmd is for agents that work on one task together. They share one folder, see each other's work at once, and swarmd merges save by save. [Why it isn't copy-on-write](#why-it-isnt-copy-on-write) has the reasons.

It's no filesystem and makes no copies of your project. swarmd sits beside the folder, not in front of it. It sees each open before it goes through (with Linux's fanotify), so it knows which version every agent started from. When a save is based on an old version, swarmd merges it and puts the result back.

| Two agents | You get |
|---|---|
| Changed different lines | Both changes |
| Added something at the same place | Both additions |
| One edited, the other reformatted the whole file | The edit, in the new format (JS/TS, Rust, Go, C-family, and JSON) |
| Changed the same line differently | Conflict markers, and a copy of the second save in `.git/swarmd/`. Subagents of one program [can miss this](docs/DESIGN.md#known-gaps) |
| One undid its own edit, or ran `git checkout` | The undo wins |

swarmd merges text, not meaning. Two changes that merge cleanly can still be wrong together, so keep running your tests. It skips binary files, files over 8 MB, and folders like `node_modules` and `target`.

## How well it works

Edits lost on btrfs:

| Test | Plain folder | swarmd |
|---|---:|---:|
| 24 Claude Code or Codex agents rewriting parts of Express, 6 runs | 16 of 546 | 0 of 546 |
| 4 formatters, ESLint, renames, and 12 writers on 13 files | 37 of 144 | 0 of 144 |
| 10,000 simulated agents, one save every 15 seconds | 17 of 30,000 | 0 of 1,636,651 |
| 10,000 simulated agents saving at the same instant | 14,053 of 20,000 | 4 of 120,000 |

The 4 losses all came from one run, and the cause isn't known yet.

It costs about 0.015 ms per file you open, so searching a whole project with `rg` takes 5 to 10% longer. With 40 real Claude Code agents on a project of 1,200 files, it used 35 MB of memory. Memory grows with the number of files and agents: 435 MB for 10,000 simulated agents on 40,000 files.

If your agents rarely touch the same file, a plain folder is often fine too. [docs/DESIGN.md](docs/DESIGN.md) has every measurement and known gap.

## Stop it safely

```sh
swarmd off /path/to/project
```

swarmd finishes the saves under way, merges them, and exits, usually in about 0.2 seconds. Ctrl-C, `docker stop`, and shutting down the machine do the same.

> [!CAUTION]
> Let your agents finish first. Once nobody merges, an agent that read a file earlier can save its old text over someone else's work. `off` warns you if agents saved in the last minute.

`kill -9` and running out of memory give swarmd no time to finish, so saves from that last moment can be lost. The service starts again at once.

<details>
<summary>Let your agents know when swarmd stops</summary>

```sh
swarmd alert /path/to/project
```

This waits until swarmd ends for any reason. Then it says whether everything was merged, which files to check if not, and what your agents should do next.

Claude Code notices when a command it started in the background ends. With the skill, the lead agent starts this one and warns its subagents.

</details>

## Run it elsewhere

<details>
<summary>Docker</summary>

```sh
docker build -f docker/Dockerfile -t swarmd:local .
```

[Pick a Compose example](docker/README.md): the daemon on the host, in a sidecar, or in one container with your agents. Only the daemon needs extra rights: `CAP_SYS_ADMIN` to pause file opens, and `CAP_SYS_PTRACE` to see whether a program still has a file open.

</details>

<details>
<summary>Omarchy 4</summary>

Build and install the package, then add the panel to your bar:

```sh
(cd omarchy && makepkg -si)
plugins="${XDG_CONFIG_HOME:?}/omarchy/plugins"
mkdir -p "$plugins"
cp -r /usr/share/swarmd/swarmd.panel "$plugins/"
omarchy plugin validate "$plugins/swarmd.panel"
omarchy plugin enable swarmd.panel --section right
```

The panel lists your folders with a switch for each, today's counts, and recent merges and conflicts. A red **!** means a conflict happened today, even if you resolved it. A question mark means a watch is down or its statistics are missing.

To start swarmd from the menu, merge the entry in [omarchy-menu.jsonc](omarchy/omarchy-menu.jsonc) into `$XDG_CONFIG_HOME/omarchy/extensions/omarchy-menu.jsonc`. Then focus a terminal or Files window and choose **Swarm this folder**.

</details>

<details>
<summary>exe.dev</summary>

Keep one project on one persistent VM and run all agents in that folder. [Set up swarmd on exe.dev](docs/EXE-DEV.md) has the steps. They haven't been tested on a real VM yet.

</details>

## Commands

| Command | What it does |
|---|---|
| `swarmd on [dir]` | Start now and at boot |
| `swarmd off [--now] [dir]` | Merge what was saved, then stop. `--now` skips the question |
| `swarmd status [--json]` | Folders, memory, active agents, and today's merges and conflicts |
| `swarmd log [-f] [dir]` | Merges and conflicts, with file and time. `-f` keeps watching |
| `swarmd alert [dir]` | Wait until swarmd stops, then say what to do |
| `swarmd doctor` | Check whether swarmd can run in this folder. It changes nothing |

Leave out `[dir]` to use the current folder.

<details>
<summary>What <code>swarmd status</code> counts</summary>

Each program that writes counts as one agent, so a formatter counts too. Totals reset at midnight.

With `--json` you get a `folders` list. For each folder, `up` means the daemon is running, `managed` means systemd runs it, and `enabled` means it starts at boot. It also has `agents`, `saves`, `merges`, `conflicts`, `memory_bytes`, and the last 20 `events` of today. If `reporting` is false, there are no current counters.

The numbers and recent file names are in `/run/swarmd/`, where every user of the machine can read them.

</details>

## Work on swarmd

<details>
<summary>Run the tests</summary>

The first command needs no root. It includes thousands of random edits, delivered late and out of order.

```sh
cargo test --release
```

The others start a real daemon with `sudo`, and wipe their own folders inside the scratch folder you give them:

```sh
test/soak.sh /scratch 3 5                   # 12 ways of saving, 3 rounds, 5 at a time
python3 test/stop.py /scratch/stop          # stop and kill swarmd while 40 programs save
test/prepare-express.sh                     # fetch a real project into proj/ (needs npm)
test/tools.sh proj/express-big /scratch 3   # formatters, linters, and scripts all at once
test/crowd.sh /scratch 10000 2500 0 2 5     # 10,000 agents at the same instant
test/endure.sh /scratch 10000 2500 480 15   # 8 hours
```

`test/agents/` runs the same job with real Claude Code or Codex agents in four ways: one agent, a worktree each, a plain shared folder, and swarmd. It uses your login and your usage.

</details>

<details>
<summary>Find your way around the code</summary>

| Path | What's there |
|---|---|
| `src/daemon.rs` | The daemon: who opened what, which version a save came from, and merging |
| `src/layout.rs` | Merging as code, so that formatting doesn't cause conflicts |
| `src/cli.rs`, `src/doctor.rs`, `src/stats.rs`, `src/alert.rs` | The commands above |
| `src/sim.rs` | The random test |
| `skill/` | The skill for Claude Code |
| `test/` | Stress tests, and the comparison with real agents |
| `service/` | The systemd unit, and an optional helper that has an agent resolve conflicts |

</details>

## Why it isn't copy-on-write

swarmd began as a copy-on-write filesystem for macOS: each agent got a private view of the project, and its work was merged when it published. That's a good way to keep agents apart. We dropped it because of what we wanted agents to be able to do:

- **Work as subagents.** Linux can give each *process* its own view of a folder. Claude Code's subagents all run inside one process, so there's no boundary to hang a private view on.
- **Need no setup.** Without that boundary, every agent would have to say which copy is its own. That takes a hook or an instruction, and an agent that forgets it writes to the wrong place.
- **Build on each other.** In a private copy, an agent can't use the function its neighbor wrote a minute ago until somebody merges it.

To merge safely, you don't need to keep agents apart. You need to know which version of a file each save started from, and Linux can tell swarmd that. So the files stay ordinary files, and merging happens at every save.

| | Copy-on-write workspaces | swarmd |
|---|---|---|
| Other agents' work | Hidden until it's merged | Visible right away |
| Merging | One big step at the end | Many small ones along the way |
| Half-finished work of others | Can't get in your way | Can break your tests for a moment |
| Throwing away one agent's work | Easy, drop its copy | Hard, it's mixed with the rest |

swarmd isn't trying to replace them. Use separate copies when agents do unrelated tasks, try different answers to the same one, or shouldn't be trusted with the real folder. Use swarmd when many agents work on one change together.

## License

[MIT](LICENSE)
