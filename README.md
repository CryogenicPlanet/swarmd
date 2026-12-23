# swarmd

![swarmd. Many coding agents. One folder. Nobody overwrites anybody. A swarm of characters flows into one file, a line for each agent.](docs/art/title.png)

swarmd lets many coding agents edit one ordinary folder at the same time without overwriting each other. It runs in the background on Linux. Your agents need no hooks, no worktrees, and no instructions: they open and save files as usual.

The point is confidence. In a shared folder, a lead agent has a good reason to hold back: every extra agent is one more that can overwrite the others. With swarmd that reason is gone, and [the skill](#swarm-a-job-with-claude-code) tells Claude so. In our test with four big changes at once, Claude started about 90 subagents with swarmd and its skill, and about 30 without.

![Two agents each add a line to the same file. In a plain folder the second save overwrites the first edit. With swarmd both edits are there.](docs/art/how.svg)

> [!WARNING]
> This is early software. It runs as root and briefly pauses every file open in the folder it watches. Use it on a project that's in git.
>
> `v0.1.0-alpha.2` has two known faults. **It can get stuck in a slow state when a lot is saved for a long time.** With 20,000 simulated agents that wanted 500 saves a second, it was fine for 24 minutes, then slowed down and didn't recover. After 57 minutes it began to lose edits. About 90 real Claude subagents made 4 to 6 saves a second, and 92 in the busiest second. If `swarmd status` says that it's behind, let your agents finish, and restart it. And when an agent changes a line it added earlier, the file can keep both the old and the new line. We're working on both.

## Get started

You need Linux on x86-64, and a project on btrfs. ext4 works too, but we've tested it less. Download the alpha build, one file with no dependencies, and turn it on:

```sh
curl -fsSL https://github.com/CryogenicPlanet/swarmd/releases/download/alpha/swarmd-linux-x86_64.tar.gz | tar xz
./swarmd/swarmd on /path/to/project   # asks for sudo
```

Then start your agents in that folder: Claude Code, Codex, a formatter, a script, or all of them together. Watch what swarmd merges with `swarmd log -f /path/to/project`.

`on` copies swarmd to `/usr/local/bin` and installs it as a systemd service that also starts at boot. swarmd only runs in git projects, and keeps its own files in `.git/swarmd/`, where git never lists them. To update, download it again, then run `swarmd off` and the new `./swarmd/swarmd on` when no agents are working.

### Swarm a job with Claude Code

Give Claude one big job, and tell it to swarm it in this folder:

```text
<your job>

Swarm this: work on all of it at the same time, with as many subagents as you want,
all in this folder. Don't use git worktrees.
```

Without the last sentence, Claude may give each subagent a worktree and merge them afterwards. We test with these same words, with and without swarmd.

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

### Four big changes at the same time

Four Claude Code sessions change all of [math.js](https://github.com/josdejong/mathjs) (677 files) at once: one comments every function, one renames every one-letter variable, one documents every error, and one works out the complexity of every function. 192 files need more than one of these changes. Each session is [told to swarm its change](#swarm-a-job-with-claude-code) without worktrees. We ran it twice each way, with Sonnet at medium effort:

| | Plain folder | Plain folder, told to start 22 each | swarmd and its skill |
|---|---:|---:|---:|
| Subagents Claude started | 27 and 30 | 88 and 88 | 90 and 88 |
| Files changed by several agents | 182 and 202 | 213 and 205 | 198 and 197 |
| Saves made from an old version of the file | 1 and 0 | 39 and 6 | 39 and 33 |
| Lines of other agents missing from those saves | 9 and 0, overwritten | 216 and 35, overwritten | 285 and 357, all merged back in |
| All changes in place and all tests passing | after 12:10, and never (702 of 703) | after 4:50 and 10:40 | after 4:00 and 7:10 |
| Memory of all programs together | 2.7 and 2.4 GB | 4.4 and 11.8 GB | 3.8 and 8.5 GB |

Claude got the same words in the first and last column. With swarmd and its skill, which says that saves get merged, it started three times as many subagents. They saved from an old version 72 times in two runs, and no line was lost. That's what swarmd is for: it makes it safe to start more agents. It doesn't make each of them faster, and two runs don't prove a speedup: the second plain run had all but one change in place after 4:30.

The middle column is a control: no swarmd, the skill's advice on planning without its words on merging, and a fixed number of subagents. They overwrote 251 lines of each other. 8 of them noticed that their edit was gone and made it again, and in the end every change was in place. With swarmd, the lines were merged back without anybody looking. Merging got in the way once: an agent broke the line ends of a file and repaired it from an older copy. swarmd kept the broken lines, and the agent had to fix them again.

When one Claude leads all four changes, it gives each subagent files of its own, and swarmd had almost nothing to merge. In one run each, a single agent took 25:29, and 30 subagents with swarmd took 7:40. With 50 it took 12:00, so more agents didn't help there. 23 subagents in a plain folder still had 2 of 703 changes missing after 10:55, because they overlooked them.

### What it costs

**Time.** About 0.015 ms per file you open. You'll notice it most when a program opens thousands of files and does little else:

| `rg` over a project | Without swarmd | With swarmd |
|---|---:|---:|
| Express, 234 files | 6 ms | 9 ms |
| Express with `node_modules`, 7,432 files | 16 ms | 18 ms |
| stdlib, 7,867 files | 22 ms | 124 ms |

swarmd doesn't watch `node_modules`, so searching it costs nothing extra. A save takes about 0.04 ms longer, and `git status` 5 to 10%.

**Memory.** 35 MB with 40 real Claude Code agents on 1,200 files, and 548 MB with up to 64 at once on 4,556 files. swarmd remembers for 10 minutes which version each program read, and keeps the versions that somebody may still save from. So memory grows with how much your agents read and save in that time. Type checks that read the whole project count the most.

**Disk.** At most 4 MB in our runs with real agents, all of it in `.git/swarmd/`. For the same job on a project of 10 MB, 45 git worktrees added 467 MB, although they shared one `node_modules`. Each with its own would need another 245 MB.

If your agents rarely touch the same file, a plain folder is often fine too. In a job where each agent had files of its own, only 2 of 1,080 saves came from an old version. [docs/DESIGN.md](docs/DESIGN.md) has every measurement and known gap.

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

`test/agents/` runs the same job with real Claude Code or Codex agents in several ways, such as one agent, a worktree each, a plain shared folder, and swarmd. It uses your login and your usage. This is the test with four big changes, and a count of how often agents met in one file:

```sh
test/agents/prepare-port.sh mid && test/agents/prepare-cross.sh
JOB=cross-read EFFORT=medium test/agents/ways.sh claude each-shared 1
JOB=cross-read EFFORT=medium test/agents/ways.sh claude each-swarmd 1
python3 test/agents/together.py runs/cross-read-claude-each-*
```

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
