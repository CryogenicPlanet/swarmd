---
name: share-the-work
description: How to split a big job between many subagents that work in this one folder at the same time. Read this before you plan a job or start subagents.
---

# Many agents in one folder

Start many agents, all at once, in this folder, without worktrees.

**If you lead the job**

1. Start everybody within a minute or two. Don't send one agent ahead to lay the groundwork while the rest wait. If all of them need something (shared types, names, signatures), write a rough version yourself in one go. They correct and extend it as they work.
2. Cut the job into many small shares, three or four times as many as agents. Go by lines of code, not by number of files, and make shares of hard code smaller. Split a hard module, or even one big file. Write them as a numbered list in a new folder outside this one, the hardest first.
3. Write what everybody must know next to that list, with the rules below. Then start all agents in one message, each with the same two lines: read that file, and work through the list.
4. When all are done, run the full checks. If a lot fails, share that out too.

**Rules to give every subagent**

> - Take the first free share on the list: `mkdir <that folder>/taken-<number>` works for one agent only. If it fails, try the next number. When a share is done, take another, until none is left.
> - Others work in this folder at the same time. Edit any file your work needs, shared ones too.
> - Never sleep or wait for another agent. If something shared is missing, look once more, then add it yourself.
> - Check your own files, after a batch of them and not after each. If someone else's half-done file is in the way, make the fix if it is small, or else name it in your reply and finish. The lead runs the full checks at the end.
> - If a file changed since you read it, read it again and go on. Don't undo it.
> - Change shared files with an edit tool, `sed -i`, or a script that reads and saves in one go. Don't write out a whole shared file from what you read earlier.
> - Don't run `git checkout`, `git restore`, `git stash`, or `git reset`. That undoes the work of the others.
