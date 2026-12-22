#!/usr/bin/env bash
# One job done four ways. JOB=shop adds 24 endpoints to a small shop API (shop.js),
# JOB=refactor moves validator.js to strict TypeScript (refactor.js).
# Usage: [JOB=shop|refactor] ways.sh <claude|codex> <solo|worktree|plain|swarmd> <run id>
#   solo      one agent does all of it
#   worktree  24 agents at once, a 24th of the job and a git worktree each; every finished one is
#             committed and merged into main, and the same kind of agent resolves any conflict
#   plain     24 agents at once in one folder
#   swarmd    24 agents at once in one folder, with the daemon merging
# In the first three the daemon only records (SWARM_WATCH), so all can be replayed.
# RECORD=0: no recording, and no daemon at all in the first three.
# MODEL: sonnet for Claude Code and gpt-6.2-sol for Codex unless set.
set -uo pipefail
H=$(cd "$(dirname "$0")/../.." && pwd); B=$H/target/release/swarmd; tool=$1 way=$2 id=$3
W=$H/runs/${JOB:=shop}-$tool-$way-$id; [ -d "$W" ] && { echo "$W exists"; exit 1; }
mkdir -p "$W/out"; cp -a --reflink=auto "$H/proj/$JOB" "$W/tree"; M=$W/tree; J=$H/test/agents/$JOB.js; [ "$tool" = claude ] && model=${MODEL:-sonnet} || model=${MODEL:-gpt-6.2-sol}; cd "$M" || exit 1
PATH=$H/npm/bin:$M/node_modules/.bin:$PATH  # npm/bin: optional, for machines without npm
[ -d node_modules ] && [ -d .git ] || { echo "run prepare-$JOB.sh first"; exit 1; }
if [ "$way" = solo ]; then N=1; node "$J" whole >"$W/out/0.txt"; else N=24; for i in $(seq 0 23); do node "$J" one "$i" >"$W/out/$i.txt"; done; fi
export GIT_AUTHOR_NAME=lab GIT_AUTHOR_EMAIL=lab@localhost GIT_COMMITTER_NAME=lab GIT_COMMITTER_EMAIL=lab@localhost
if [ "${RECORD:-1}" = 1 ]; then sudo env SWARM_TRACE=1 $([ "$way" != swarmd ] && echo SWARM_WATCH=1) "$B" watch "$M" >"$W/daemon.log" 2>&1 &
elif [ "$way" = swarmd ]; then sudo "$B" watch "$M" >"$W/daemon.log" 2>&1 & else : >"$W/daemon.log"; fi; sleep 1
s=$(date +%s.%N); say() { echo "{\"t\":$(echo "$(date +%s.%N) $s" | awk '{printf "%.2f",$1-$2}'),\"job\":$1,\"what\":\"$2\"}" >>"$W/events.jsonl"; }
echo "$s" >"$W/start"
agent() { # name, prompt; works in the current directory
  if [ "$tool" = claude ]; then timeout 3600 claude -p "$2" --model "$model" --disallowedTools "Task Agent" --permission-mode acceptEdits --allowedTools "Read Edit Write Grep Glob Bash" --output-format stream-json --verbose </dev/null >"$W/out/$1.jsonl" 2>"$W/out/$1.err"
  else timeout 3600 codex exec -m "$model" --json --dangerously-bypass-approvals-and-sandbox "$2" </dev/null >"$W/out/$1.jsonl" 2>"$W/out/$1.err"; fi || echo "$1 failed" >>"$W/failed"; }
job() { say "$1" start; agent "$1" "$(cat "$W/out/$1.txt")"; say "$1" done; }
land() { # merge one finished worktree; one at a time
  exec 9>"$W/lock"; flock 9; cd "$M"
  if git merge --no-edit -q "job-$1" >"$W/out/$1.merge" 2>&1; then say "$1" merged; else
    say "$1" conflict; git diff --name-only --diff-filter=U | tr '\n' ' ' >>"$W/conflicts"; echo "job $1" >>"$W/conflicts"
    agent "$1-fix" "A git merge in this repository stopped on conflicts. Resolve every conflict so the work of BOTH sides is kept, $([ $JOB = shop ] && echo 'run npx prettier --write on the files you resolved' || echo 'check with npm run typecheck'), then finish with git add and git commit --no-edit. Do not run tests, and change nothing else."
    if [ -z "$(git diff --name-only --diff-filter=U)" ] && [ ! -e .git/MERGE_HEAD ]; then say "$1" resolved; else git add -A; git commit -q --no-edit; say "$1" gave-up; echo "$1 merge unfinished" >>"$W/failed"; fi
  fi; }
tree() { T=$W/trees/$1; ( flock 8; git worktree add -q -b "job-$1" "$T" ) 8>"$W/wlock"; ln -s "$M/node_modules" "$T/node_modules"
  cd "$T" && job "$1" && git add -A . && git commit -qm "job $1"; land "$1"; }
case $way in
  solo) job 0;;
  worktree) p=(); for i in $(seq 0 $((N-1))); do tree "$i" & p+=($!); done; wait "${p[@]}";;
  plain|swarmd) p=(); for i in $(seq 0 $((N-1))); do job "$i" & p+=($!); done; wait "${p[@]}";;
  *) exit 1;; esac
say -1 end; wall=$(tail -1 "$W/events.jsonl" | grep -o '[0-9.]*' | head -1); sleep 1.5; p=$(pgrep -f "^[^ ]*swarmd watch $M\$" | head -1); [ -n "$p" ] && echo "$(awk '/VmHWM/{printf "peak %.0f MB",$2/1024}' /proc/$p/status), cpu $(awk '{printf "%.2f s",($14+$15)/100}' /proc/$p/stat)" >"$W/cost.txt"; sudo pkill -f "^[^ ]*swarmd watch $M\$"
{ echo "== $JOB $tool $way run=$id model=$model wall=${wall}s failed=$(cat "$W/failed" 2>/dev/null | tr '\n' ',')"
  node "$J" check "$M"
  [ "$way" = worktree ] && echo "   merges $(grep -c '"merged"' "$W/events.jsonl") clean, $(grep -c '"conflict"' "$W/events.jsonl") conflicted, $(grep -c gave-up "$W/events.jsonl") unfinished"
  [ "$way" = swarmd ] && echo "   daemon cost: $(cat "$W/cost.txt")" && echo "   daemon: $(cut -d' ' -f2 .swarm/log | sort | uniq -c | tr '\n' ' ')"
  python3 - "$W/out" "$tool" <<'P'
import glob,json,sys
c=o=i=0
for f in glob.glob(sys.argv[1]+"/*.jsonl"):
    for l in open(f):
        try: d=json.loads(l)
        except ValueError: continue
        c+=d.get("total_cost_usd") or 0
        if d.get("type") in("result","turn.completed"): u=d.get("usage",{}); o+=u.get("output_tokens",0); i+=u.get("input_tokens",0)+u.get("cache_read_input_tokens",0)+u.get("cache_creation_input_tokens",0)
print(f"   output tokens {o}  input tokens {i}"+(f"  cost ${c:.2f}" if c else ""))
P
  grep -A1 panicked "$W/daemon.log"; } | tee "$W/result.txt"; exit 0
