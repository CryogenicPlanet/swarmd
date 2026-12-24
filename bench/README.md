# The benchmark

One job, one prompt, one session. Every run starts from the same clean copy of the same project, and only the setup changes.

**The job:** [JS-Interpreter](https://github.com/NeilFraser/JS-Interpreter) is a JavaScript interpreter that only knows the JavaScript of 2009. Bring it up to today's: `let`, classes, generators, promises, `Map`, typed arrays, `Temporal`, and so on. Nearly all of that goes into the same two files, `interpreter.js` (5,023 lines) and `acorn.js` (2,289 lines), so agents that work at the same time will meet there. The agent gets [this text](prompt.md), whole, as its prompt. There is no `AGENTS.md` or `CLAUDE.md` in the project.

**The finish line:** 17,000 of the 23,204 official JavaScript tests ([test262](https://github.com/tc39/test262)) that the agent is given. About 7,000 pass at the start, and Node 22 itself passes about 20,100. The question is how long each setup takes to get there. There is no time limit in the prompt, because models are bad at judging time.

**The check:** another 23,323 of the official tests, which the agent never sees. They show whether the language really works, or only the tests it was given.

An earlier job, 20 features for Commander.js, was too small: Claude did it alone in 5 minutes, and got 20 of 20.

## The five setups

| | Added after the job's text | swarmd merges | Skill in the project |
|---|---|---|---|
| **1. Free choice** | nothing, so subagents aren't mentioned | no | no |
| **2. Worktrees** | "Use as many subagents as you'd like, with git worktrees if you want." | no | no |
| **3. Shared folder** | "Use as many subagents as you'd like, all in this folder." | no | no |
| **4. Shared folder and swarmd** | the same words as 3 | yes, and the agent isn't told | no |
| **5. Shared folder, swarmd, and skill** | the same words as 3, and "Use the swarmd skill." | yes | yes |

- **3 against 4** shows what merging does. The agent gets exactly the same text in both.
- **4 against 5** shows what [the skill](../skill/swarmd/SKILL.md) does. The skill and the sentence that names it are all that's added.
- **1 and 2** are what you'd do without swarmd.

The skill is copied to `.claude/skills/swarmd/SKILL.md` for Claude Code, and to `.agents/skills/swarmd/SKILL.md` for Codex. Only the prompt of setup 5 mentions it.

## Two harnesses

Claude Code and Codex are started by a file each, [claude.sh](claude.sh) and [codex.sh](codex.sh). Everything else is the same. Their results are never put into one table.

| | Claude Code | Codex |
|---|---|---|
| Model | `claude-sonnet-5-6`, medium effort | `gpt-6.2-sol`, medium effort |
| Starts with | an empty config folder | an empty home folder |
| Subagents at once | up to 64, its own limit | up to 64, set by us, in all setups |
| What it sees of a skill | name and description | only the name |
| Subagents when nobody mentions them | allowed | Codex tells its model not to use them |

Starting empty means no personal instructions, skills, plugins, hooks, or MCP servers. (`claude --safe-mode` does that too, but it also blocks the skill that setup 5 needs. The empty folder gives the same result.) To see what an agent really gets in each setup, without using a model:

```sh
bench/show.sh claude
bench/show.sh codex
```

## What is reported

| Question | Numbers |
|---|---|
| **Did it work?** | whether it reached the finish line and how long that took, hidden tests that pass at the end and after every 5 minutes, tests that passed before and now fail, lines of code added, files with conflict markers |
| **How was it done?** | subagents started, subagents at once, whether the skill was read, worktrees made, tokens |
| **Collisions** | files changed, files with collisions, collisions, lines of others that were hit |
| **What became of those lines?** | kept because swarmd merged them, overwritten, written again by an agent, still missing at the end |
| **Git** | merges, merges that stopped on a conflict, undo commands |
| **The machine** | processor time, cores in use, time spent waiting for a processor, memory, disk added, and swarmd's own processor time and memory |

The harness scores with its own copy of the test runner. The report also shows what to check by hand: whether the test runner was changed, whether the session ever mentions the hidden tests, and every place in the code that might hand the program to Node (`eval`, `new Function`, `vm`), which the prompt forbids.

Left out of the official tests: modules, internationalization, proposals, and tests that need several engines or threads. Also 70 tests that take so long on the untouched interpreter that they only sometimes make the 5-second limit ([slow.txt](slow.txt)). The rest was split in two by a hash of each file's name ([split.py](split.py)).

A **collision** is a save made from an old version of a file, after somebody else changed it. swarmd writes down every save in all five setups, and in 1 to 3 it does nothing else, so collisions are counted in the same way everywhere. Worktrees keep agents apart until the end, so there you see merges that stop on a conflict instead.

## Rules

- Three rounds. Each has all five setups, in a shuffled order. Every run is reported, also the bad ones.
- One run at a time on a machine. The harness stops a run after 3 hours, and the agent isn't told. A run that gives up before the finish line is reported as it is.
- All runs of a comparison have the same prompt, skill, swarmd, agent program, model, and machine. `report.mjs` refuses to mix them. If one of these changes, all setups run again.
- The name of the folder doesn't tell the agent which setup it's in, and each run has its own empty `/tmp`.

## Run it

It needs Linux with btrfs, Node, `jq`, `sudo`, and a login for the agent program. It uses your subscription.

```sh
cargo build --release
BATCH=check bench/run.sh script 3-shared 1            # no agent: 20 small programs, to check the counting
BATCH=dec-24 bench/all.sh claude 3                    # three rounds of all five setups
node bench/report.mjs ~/bench-runs/dec-24
```
