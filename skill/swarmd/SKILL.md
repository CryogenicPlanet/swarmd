---
name: swarmd
description: This folder is watched by swarmd, which merges the saves of agents that edit the same files at the same time. Up to 60 subagents can work in this one folder at once, also in the same files. Read this before you plan a job, start subagents, or when files change that you didn't touch.
---

# Working in a folder with swarmd

`swarmd status` shows whether swarmd is on for this folder. If it isn't, this doesn't apply. Never stop or kill swarmd yourself.

When two agents save the same file, swarmd merges both saves within milliseconds. So you can start many agents, all at once, in this folder, without locks or rules about who may touch which file. You'll rarely need git worktrees here. In one shared folder everybody can build on what the others just wrote, and there is nothing to merge at the end. A worktree can still make sense for something separate, such as trying out another solution.

**If files change that you didn't touch**

Another session is adding its own work here. That's normal, and swarmd keeps both. Carry on in this folder: you don't need a copy or a worktree, and you don't have to wait until the others are done. If a test fails in someone else's half-done code, run your own tests and the ones that were there before. When those pass you're done, and you can say in your answer what else was failing. The rules for subagents below, from "Edit any file your work needs" on, are good for you too.

**If you lead the job**

1. Look once: the instructions, the project's scripts, and which files the job is about. Do what a line or two of shell can do for all files, such as renames. Don't run the tests or write other code first.
2. Cut the job into small shares, two to four times as many as agents. Go by lines of code, not by number of files, and split a hard module or a big file. Write them to `list.md` in a new folder from `mktemp -d`, one share per line and nothing else in it, so that line 5 is share 5. Files that many others import come first, then the biggest shares, and small ones last, so that nobody is still busy with a big one when the others are done.
3. End the list with the checks of the whole project, each as a share of its own: type errors, tests, and whether anything was left out. Fixing the type errors takes longest, so make one share of it for each folder. The first agents to run out of work do these while the others finish.
4. If all of them need something new, such as shared types or names, write a rough version in one go. They correct and extend it as they work.
5. Start `swarmd alert` as a background command of its own. It ends only if swarmd stops, and prints what to do. Send that to every agent still at work, at once. Set no timers or wake-ups: you are told when an agent or a command ends.
6. Write `rules.md` next to the list: what everybody must know, and the rules below. Then start all agents in one message, each with this one line as its prompt and nothing more: `Read <folder>/rules.md and do what it says.` Writing the rules out in every prompt takes 3 seconds for each agent, and the last ones never get started. Start 40 to 60 for a job of a few hundred files, and fewer for a small one. Claude Code runs 64 at once at most, and Codex as many as its settings allow.
7. When all are done, or only one or two are still busy, run the full checks once yourself, count that everything asked for is there, and look for `<<<<<<<`. Fix a handful of problems yourself, and share out more than that. Then stop the `swarmd alert` command: while it runs, your session can't end.

**Rules to give every subagent**

> - Do the work yourself. Don't start subagents: only the lead does, and yours would take the places of others.
> - Take the first free share from the top of the list, with a command of its own, so that you see what you got. This gives it to one agent only: `for i in $(seq <number of shares>); do mkdir <folder>/taken-$i 2>/dev/null && sed -n "${i}p" <folder>/list.md && break; done`. When it is done, run that again. When it prints nothing, reply and stop. The checks at the end of the list are for whoever got them, so don't do them as well.
> - A share is done when the files show it. Look at them with a command before you take the next one. If you can't do a piece, say which one and why in your reply.
> - Others work in this folder at the same time, and swarmd merges what you all save. Edit any file your work needs, shared ones too.
> - Keep the comments, and change nothing that nobody asked for.
> - Never sleep or wait for another agent. If something shared is missing, look once more, then add it yourself.
> - Check, format, and fix only your own files, after a batch of them and not after each. If someone else's half-done file is in the way, make the fix if it is small, or else go on without it.
> - Start tests and other long commands with a time limit, such as `timeout 300`, and end them with `</dev/null`, so that none waits forever. Don't stop programs by name (`pkill`): the others run the same ones.
> - If a file changed since you read it, read it again and go on. Don't undo it.
> - Change shared files with an edit tool, `>>`, `sed -i`, or a script that reads and saves in one go. Don't write out a whole shared file from what you read earlier.
> - In a shared file, delete only the exact lines you mean, with an edit tool. Never delete by line number, as the others move the lines, or from one pattern to another (`sed '/a/,/b/d'`): if the second is not found, everything after the first is gone.
> - Don't run `git checkout`, `git restore`, `git stash`, or `git reset`. swarmd takes that as undoing the others on purpose, and their work is gone.
> - `<<<<<<<` in a file means two of you changed the same line. Keep what both meant.

**What it can't do**

It merges text, not meaning: two changes that merge cleanly can still be wrong together. It doesn't merge binary files or files over 8 MB.
