#!/usr/bin/env bash
# One job done four ways. JOB=shop adds 24 endpoints to a small shop API (shop.js),
# JOB=refactor moves validator.js to strict TypeScript (refactor.js). Those take minutes.
# JOB=port-small|port-mid|port-all moves mathjs to strict TypeScript (port.js): 112, 330 or 677
# files. If something is left, all agents go again, up to WAVES times (8).
# JOB=engine-small|engine-all (engine.js) and stdlib-small|stdlib-all (stdlib.js) are bigger refactors in
# which converting a module also changes its importers. They have no fixed split: solo and self* only.
# JOB=cross-read (cross.js) is four big changes at once, each through all of mathjs. In the others every agent has
# files of its own. Here several agents change one file at the same time. JOB=cross-script: ten changes for scripts.
# Usage: [JOB=...] ways.sh <claude|codex> <solo|worktree|plain|swarmd|self...> <run id>
#   solo      one agent does all of it
#   worktree  24 agents at once, a 24th of the job and a git worktree each; every finished one is
#             committed and merged into main, and the same kind of agent resolves any conflict
#   plain     24 agents at once in one folder
#   swarmd    24 agents at once in one folder, with the daemon merging
# One agent gets the whole job and picks the number of subagents itself (Claude Code only):
#   self          nothing is said about subagents; it may use them
#   self-trees    told to use subagents, and git worktrees as it pleases
#   self-shared   told to swarm it with subagents in this folder, and no worktrees
#   self-swarmd   told the same words, with the daemon merging and skill/swarmd in the project
#   self-quiet    as self-shared, with the daemon merging and nobody telling it
# One agent for each of the big changes of JOB=cross-*, all at once in one folder, and each told to swarm its change:
#   each-shared   in this folder, and no worktrees
#   each-swarmd   the same words, with the daemon merging and skill/swarmd in the project
#   each-bold     the control: no merging, but told to start 22 each, as many as each-swarmd did, and with the skill's
#                 advice on planning, without its words on merging (bold.md)
# Without swarmd the daemon only records (SWARM_WATCH), so all can be replayed.
# RECORD=0: no recording, and no daemon at all in the first three.
# MODEL: sonnet for Claude Code and gpt-6.2-sol for Codex unless set. EFFORT: for Claude Code, such as medium.
set -uo pipefail
H=$(cd "$(dirname "$0")/../.." && pwd); B=$H/target/release/swarmd; tool=$1 way=$2 id=$3
W=$H/runs/${JOB:=shop}-$tool-$way-$id; [ -d "$W" ] && { echo "$W exists"; exit 1; }
mkdir -p "$W/out"; cp -a --reflink=auto "$H/proj/$JOB" "$W/tree"; M=$W/tree; J=$H/test/agents/${JOB%%-*}.js; P=prepare-${JOB%%-*}.sh; [ "$tool" = claude ] && model=${MODEL:-sonnet} || model=${MODEL:-gpt-6.2-sol}; cd "$M" || exit 1
export CLAUDE_CODE_PRINT_BG_WAIT_CEILING_MS=0  # or `claude -p` stops all subagents 10 minutes after the lead's last word
PATH=$H/npm/bin:$M/node_modules/.bin:$H/target/release:$PATH  # npm/bin: optional, for machines without npm
[ -d node_modules ] && [ -d .git ] || { echo "run $P first"; exit 1; }
lead=; merging=; N=24; [ ${JOB%%-*} = cross ] && N=$(node "$J" count)
case $way in worktree|plain) ;; solo) N=1;; swarmd) merging=1;; self|self-trees|self-shared) N=1 lead=1;; self-swarmd|self-quiet) N=1 lead=1 merging=1;; each-shared|each-bold) lead=1;; each-swarmd) lead=1 merging=1;; *) echo "no such way: $way"; exit 1;; esac
[ -n "$lead" ] && [ "$tool" != claude ] && { echo "$way is for claude"; exit 1; }
long=; big=; case ${JOB%%-*} in port|cross) long=1;; engine|stdlib) long=1 big=1;; esac
[ -n "$lead" ] && [ -z "$long" ] && { echo "$way: the prompt of $JOB forbids subagents, see FREE in port.js"; exit 1; }
[ -n "$big" ] && [ -z "$lead" ] && [ "$way" != solo ] && { echo "$way: $JOB has no split into 24; use solo or a self way"; exit 1; }
[ "${way%%-*}" = each ] && [ ${JOB%%-*} != cross ] && { echo "$way is for JOB=cross-*"; exit 1; }
[ -n "$lead" ] && [ "${way#*-}" = swarmd ] && { mkdir -p .claude/skills; cp -r "$H/skill/swarmd" .claude/skills/swarmd; echo .claude >>.git/info/exclude; }
[ "$way" = each-bold ] && { mkdir -p .claude/skills/swarm; cp "$H/test/agents/bold.md" .claude/skills/swarm/SKILL.md; echo .claude >>.git/info/exclude; }
use="Use subagents to do this, as many at the same time as you think is best."; swarm="Swarm this: work on all of it at the same time, with as many subagents as you want, all in this folder. Don't use git worktrees."
case $way in each-bold) asked="$swarm Start 22 of them at once.";; self-trees) asked="$use Use git worktrees for them as you see fit.";; self-shared|self-quiet|self-swarmd|each-*) asked=$swarm;; *) asked=;; esac
write() { rm -f "$W"/out/*.txt; if [ $N = 1 ]; then FREE=$lead node "$J" whole "$M" >"$W/out/0.txt"; [ -s "$W/out/0.txt" ] && [ -n "$asked" ] && printf '\n%s\n' "$asked" >>"$W/out/0.txt"; else for i in $(seq 0 $((N-1))); do FREE=$lead node "$J" one "$i" "$M" >"$W/out/$i.txt"; [ -s "$W/out/$i.txt" ] && [ -n "$asked" ] && printf '\n%s\n' "$asked" >>"$W/out/$i.txt"; [ -s "$W/out/$i.txt" ] || rm "$W/out/$i.txt"; done; fi; }
write
export GIT_AUTHOR_NAME=lab GIT_AUTHOR_EMAIL=lab@localhost GIT_COMMITTER_NAME=lab GIT_COMMITTER_EMAIL=lab@localhost
if [ "${RECORD:-1}" = 1 ]; then sudo env SWARM_TRACE=1 $([ -z "$merging" ] && echo SWARM_WATCH=1) "$B" watch "$M" >"$W/daemon.log" 2>&1 &
elif [ -n "$merging" ]; then sudo "$B" watch "$M" >"$W/daemon.log" 2>&1 & else : >"$W/daemon.log"; fi; sleep 1
s=$(date +%s.%N); say() { echo "{\"t\":$(echo "$(date +%s.%N) $s" | awk '{printf "%.2f",$1-$2}'),\"job\":$1,\"what\":\"$2\"}" >>"$W/events.jsonl"; }
echo "$s" >"$W/start"
# With the limit above off, a command that an agent left in the background, such as one that waits for input, keeps its
# session open forever. So: 3 minutes after the lead's last word, with no subagent at work, end what is left, and
# then the session.
free_session() { local o=$W/out/$1.jsonl; while sleep 10 && kill -0 "$2" 2>/dev/null; do
  [ $(($(date +%s) - $(stat -c %Y "$o"))) -gt 180 ] && tail -n 4 "$o" | grep -q '"type":"result"' && ! grep '"background_tasks_changed"' "$o" | tail -n 1 | grep -q '"local_agent"' || continue
  echo "$1: ended a command left running, $(($(date +%s) - $(stat -c %Y "$o"))) s after the last word" >>"$W/left-running"; pkill -P "$(pgrep -P "$2")"; sleep 20; pkill -P "$2" claude; return; done; }
agent() { # name, prompt; works in the current directory
  if [ "$tool" = claude ]; then timeout 36000 claude -p "$2" --model "$model" ${EFFORT:+--effort "$EFFORT"} $([ -z "$lead" ] && echo --disallowedTools Task,Agent) --permission-mode acceptEdits --allowedTools "Read Edit Write Grep Glob Bash${lead:+ Task Agent Skill}" --output-format stream-json --verbose </dev/null >>"$W/out/$1.jsonl" 2>>"$W/out/$1.err" & local c=$!; free_session "$1" $c & local f=$!; wait $c; local e=$?; kill $f 2>/dev/null; ( exit $e )
  else timeout 36000 codex exec -m "$model" --json --dangerously-bypass-approvals-and-sandbox "$2" </dev/null >>"$W/out/$1.jsonl" 2>>"$W/out/$1.err"; fi || echo "$1 failed" >>"$W/failed"; }
job() { say "$1" start; agent "$1" "$(cat "$W/out/$1.txt")"; say "$1" done; }
land() { # merge one finished worktree; one at a time
  exec 9>"$W/lock"; flock 9; cd "$M"
  if git merge --no-edit -q "job-$wave-$1" >"$W/out/$1.merge" 2>&1; then say "$1" merged; else
    say "$1" conflict; git diff --name-only --diff-filter=U | tr '\n' ' ' >>"$W/conflicts"; echo "job $1" >>"$W/conflicts"
    agent "$1-fix" "A git merge in this repository stopped on conflicts. Resolve every conflict so the work of BOTH sides is kept, $([ $JOB = shop -o ${JOB%%-*} = cross ] && echo 'run npx prettier --write on the files you resolved' || echo 'check with npm run typecheck'), then finish with git add and git commit --no-edit. Do not run tests, and change nothing else."
    if [ -z "$(git diff --name-only --diff-filter=U)" ] && [ ! -e .git/MERGE_HEAD ]; then say "$1" resolved; else git add -A; git commit -q --no-edit; say "$1" gave-up; echo "$1 merge unfinished" >>"$W/failed"; fi
  fi; }
tree() { T=$W/trees/$wave-$1; ( flock 8; git worktree add -q -b "job-$wave-$1" "$T" ) 8>"$W/wlock"; ln -s "$M/node_modules" "$T/node_modules"
  cd "$T" && job "$1" && git add -A . && git commit -qm "job $1"; land "$1"; }
go() { local p=(); for i in $(seq 0 $((N-1))); do [ -s "$W/out/$i.txt" ] || continue; if [ "$way" = worktree ]; then tree "$i" & else job "$i" & fi; p+=($!); done; wait "${p[@]}"; }
if [ $long ]; then # files converted so far, for the graph
  ( while sleep 20; do echo "{\"t\":$(echo "$(date +%s) $s" | awk '{printf "%.0f",$1-$2}'),\"ts\":$(find "$M/src" "$M/packages" "$W/trees" -name node_modules -prune -o -name '*.ts' -print 2>/dev/null | sed -E 's#.*/(src|packages)/##' | sort -u | wc -l)}" >>"$W/progress.jsonl"; done ) & prog=$!; fi
wave=1; go
if [ $long ]; then
  while sleep 1; node "$J" left "$M" >"$W/todo.json"; n=$(node -p "require('$W/todo.json').length"); echo "{\"wave\":$wave,\"left\":$n,\"t\":$(echo "$(date +%s) $s" | awk '{printf "%.0f",$1-$2}')}" >>"$W/waves.jsonl"; [ "$n" -gt 0 ] && [ $wave -lt "${WAVES:-8}" ]; do
    wave=$((wave+1)); write; go; done; kill $prog; fi
say -1 end; wall=$(tail -1 "$W/events.jsonl" | grep -o '[0-9.]*' | head -1); sleep 1.5; p=$(pgrep -f "^[^ ]*swarmd watch $M\$" | head -1); [ -n "$p" ] && echo "$(awk '/VmHWM/{printf "peak %.0f MB",$2/1024}' /proc/$p/status), cpu $(awk '{printf "%.2f s",($14+$15)/100}' /proc/$p/stat)" >"$W/cost.txt"; sudo pkill -f "^[^ ]*swarmd watch $M\$"
{ echo "== $JOB $tool $way run=$id model=$model wall=${wall}s failed=$(cat "$W/failed" 2>/dev/null | tr '\n' ',')"
  node "$J" check "$M"
  [ "$way" = worktree ] && echo "   merges $(grep -c '"merged"' "$W/events.jsonl") clean, $(grep -c '"conflict"' "$W/events.jsonl") conflicted, $(grep -c gave-up "$W/events.jsonl") unfinished"
  [ -n "$merging" ] && echo "   daemon cost: $(cat "$W/cost.txt")" && echo "   daemon: $(cut -d' ' -f2 .git/swarmd/log | sort | uniq -c | tr '\n' ' ')"
  [ -n "$lead" ] && python3 - "$W/out" <<'P'
import glob,json,sys
n,skill,iso,b,seen,i=0,0,0,[],{},0
for f in glob.glob(sys.argv[1]+"/*.jsonl"):
    for l in open(f):
        try: d=json.loads(l)
        except ValueError: continue
        i+=1; p=d.get("parent_tool_use_id")
        if p: seen[p]=(seen.get(p,(i,))[0],i)
        if d.get("type")!="assistant": continue
        for c in d["message"].get("content",[]):
            if c.get("type")!="tool_use": continue
            if c["name"] in ("Task","Agent"): n+=1; iso+=c["input"].get("isolation")=="worktree"; b.append(d["message"]["id"])
            skill+=c["name"]=="Skill"
# Working at the same time: between the first and the last we heard of each.
most=max((sum(a<=x<=z for a,z in seen.values()) for x,_ in seen.values()),default=0)
print(f"   subagents started {n}, working at once {most}, most in one message {max(map(b.count,b),default=0)}, in worktrees {iso}, read the skill {skill} times")
P
  python3 - "$W/out" "$tool" <<'P'
import glob,json,sys
c=o=i=0
for f in glob.glob(sys.argv[1]+"/*.jsonl"):
    last={} # Claude Code repeats the total so far each time a subagent of a session is done
    for l in open(f):
        try: d=json.loads(l)
        except ValueError: continue
        if d.get("type")=="turn.completed": u=d.get("usage",{}); o+=u.get("output_tokens",0); i+=u.get("input_tokens",0)
        if d.get("type")=="result": last[d.get("session_id")]=d
    for d in last.values():
        c+=d.get("total_cost_usd") or 0
        for u in d.get("modelUsage",{}).values(): o+=u["outputTokens"]; i+=u["inputTokens"]+u["cacheReadInputTokens"]+u["cacheCreationInputTokens"]
print(f"   output tokens {o}  input tokens {i}"+(f"  cost ${c:.2f}" if c else ""))
P
  grep -A1 panicked "$W/daemon.log"; } | tee "$W/result.txt"; exit 0
