---
name: swarmd
description: This folder is watched by swarmd, which merges the saves of agents that edit the same files at the same time. Many subagents can work in this one folder at once, without worktrees and without splitting the work by file. Read this before you plan parallel work, start subagents, or worry that another agent may overwrite an edit.
---

# Working in a folder with swarmd

`swarmd status` shows whether swarmd is on for this folder. If it isn't, this doesn't apply.

When two agents save the same file, swarmd merges both saves within milliseconds. You do nothing for it.

**Work in parallel**

- Split work by task, not by file. Two tasks that touch the same file can run at the same time.
- Start all independent tasks at once, each as a subagent in this folder. Don't make worktrees, copies, or branches for them.
- Let every subagent update shared files itself: indexes, registries, changelogs, callers. No need to collect those for the end.
- Still wait where one task needs the result of another, such as code that calls a function nobody has written yet.

**Save as usual**

- Any way of editing works: edit tools, `sed -i`, scripts, formatters.
- If a file has changed since you read it, that's another agent's work. Read it again and go on. Don't undo it.
- Don't run `git checkout`, `git restore`, `git stash`, or `git reset` on files others may be editing. swarmd takes that as undoing them on purpose, and their work is gone.

**What it can't do**

- Two agents that change the same line differently leave conflict markers. Fix them if you see `<<<<<<<`. Look for them once at the end.
- It merges text, not meaning. While others work, a type error or failing test may be theirs and half done. Check your own files as you go, and run the full checks once everybody is finished.
