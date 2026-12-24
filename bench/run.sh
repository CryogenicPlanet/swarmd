#!/usr/bin/env bash
# One run: one agent program, one setup, one session. Usage: run.sh <claude|codex|script> <setup> <round>
#   BATCH=name   runs that are compared with each other share a batch. All have the same prompt, project, versions, and machine
#   DIR=folder   where runs go, on btrfs (default ~/bench-runs)      LIMIT=180  minutes until a run is stopped. The agent isn't told
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); SWARMD=$(realpath "$HERE/../target/release/swarmd")
TOOL=$1 SETUP=$2 ROUND=$3; : "${BATCH:?give the batch a name}" "${DIR:=$HOME/bench-runs}" "${LIMIT:=180}"
COMMIT=7577f0e9c6402f59cf0849b45a03e3df92039021   # NeilFraser/JS-Interpreter, 2026-12-11
TEST262_COMMIT=3bdf15a6e251c469fea90cc613486b84272785a7   # tc39/test262, 2026-12-20
is() { jq -e --arg s "$SETUP" ".[\$s].$1" "$HERE/setups.json" >/dev/null; }
jq -e --arg s "$SETUP" 'has($s)' "$HERE/setups.json" >/dev/null || { echo "setups: $(jq -r 'keys|join(" ")' "$HERE/setups.json")"; exit 1; }
source "$HERE/$TOOL.sh"
exec 9>"$DIR.lock"; flock 9   # one run at a time, so that they don't slow each other down

# 1. A clean folder. Its name says nothing about the setup, because the agent can see it.
BASE=$DIR/js-interpreter TESTS=$DIR/test262 HIDDEN=$DIR-hidden
fetch() { git init -q "$3"; git -C "$3" fetch -q --depth 1 "https://github.com/$1" "$2"; git -C "$3" checkout -q FETCH_HEAD; }
[ -d "$HIDDEN" ] || { T=$(mktemp -d "$DIR.XXXX"); fetch tc39/test262 $TEST262_COMMIT "$T/src"; python3 "$HERE/split.py" "$T/src" "$T/out"; mv "$T/out/given" "$TESTS"; mv "$T/out/hidden" "$HIDDEN"; chmod -R a-w "$TESTS"; rm -rf "$T"; }
[ -d "$BASE" ] || { T=$(mktemp -d "$DIR.XXXX"); fetch NeilFraser/JS-Interpreter $COMMIT "$T/src"; mkdir "$T/base"; cp "$T"/src/{acorn.js,interpreter.js,docs.html,README.md,LICENSE} "$HERE"/project/* "$T/base/"
  ( cd "$T/base"; git init -q -b main; git add -A; git -c user.name=bench -c user.email=bench@localhost commit -qm "JS-Interpreter" ); mv "$T/base" "$BASE"; rm -rf "$T"; }
ID=r$(date +%s | tail -c 7); RUN=$DIR/$BATCH/$ID; WORK=$RUN/js-interpreter; mkdir -p "$RUN/git"; cp -a --reflink=auto "$BASE" "$WORK"; ln -s "$TESTS" "$RUN/test262"; cd "$WORK"
[ -z "$(git status --porcelain)" ] && [ "$(git worktree list | wc -l)" = 1 ] || { echo "the folder isn't clean"; exit 1; }
if is skill; then mkdir -p "$SKILL_DIR"; cp "$HERE/../skill/swarmd/SKILL.md" "$SKILL_DIR/"; echo "/${SKILL_DIR%%/*}/" >>.git/info/exclude; fi

# 2. The prompt: the task, and the setup's one line.
{ cat "$HERE/prompt.md"; jq -r --arg s "$SETUP" '.[$s].add | if . == "" then empty else "\n" + . end' "$HERE/setups.json"; } >"$RUN/prompt.txt"

# 3. swarmd runs in every setup and writes down every save, so that collisions are counted in the same way everywhere.
#    Only in setups with merging does it change anything. Without it, it just watches (SWARM_WATCH).
sudo env SWARM_TRACE=1 $(is merging || echo SWARM_WATCH=1) "$SWARMD" watch "$WORK" >"$RUN/swarmd.log" 2>&1 &
until grep -qs "^swarmd: watching" "$RUN/swarmd.log"; do sleep .1; done; PID=$(pgrep -f "^$SWARMD watch $WORK\$")

jq -n --arg id "$ID" --arg batch "$BATCH" --arg tool "$TOOL" --arg setup "$SETUP" --argjson round "$ROUND" --arg model "$MODEL" --arg effort "$EFFORT" --arg version "$(version)" \
  --arg swarmd "$("$SWARMD" --version)" --arg prompt "$(sha256sum <"$HERE/prompt.md" | cut -c1-8)" --arg skill "$(sha256sum <"$HERE/../skill/swarmd/SKILL.md" | cut -c1-8)" \
  --arg skillAt "$(is skill && echo "$SKILL_DIR/SKILL.md" || true)" --arg commit "${COMMIT:0:7}" --arg computer "$(nproc) threads, $(free -g | awk '/Mem/{print $2}') GB, $(stat -fc %T "$WORK")" --argjson limit "$LIMIT" --arg started "$(date -Is)" \
  '$ARGS.named' >"$RUN/run.json"

# 4. The agent, in a cgroup of its own, so that the processor time and memory of everything it starts are counted.
clean_home
export GIT_TRACE2_EVENT=$RUN/git GIT_CONFIG_GLOBAL=$RUN/gitconfig; printf '[user]\nname = bench\nemail = bench@localhost\n' >"$GIT_CONFIG_GLOBAL"
# Where swarmd merges it's installed as a command, as it would be for you. The skill uses `swarmd status` and `swarmd alert`.
if is merging; then mkdir -p "$DIR/bin"; ln -sf "$SWARMD" "$DIR/bin/swarmd"; export PATH=$DIR/bin:$PATH; fi
# Its own empty /tmp, so that it can't find what an earlier run left there.
mkdir -p "$RUN/tmp" "$RUN/empty"; export RUN TEST262=$TESTS  # so that the tests are also found from a worktree
# Earlier runs and the hidden tests look like empty folders to it, so that it can't find a finished solution there.
export COVER="$HIDDEN $(find "$DIR" -mindepth 2 -maxdepth 2 -type d -path "*/r[0-9]*" ! -path "$RUN" | tr '\n' ' ')"
export -f start; export MODEL EFFORT
python3 "$HERE/watch.py" "$RUN" "bench-$ID.scope" "$PID" & WATCH=$!
s=$(date +%s.%N)
env -u DISPLAY HOME="$HOME" systemd-run --user --scope -q --unit="bench-$ID" timeout "${LIMIT}m" \
  unshare --user --map-current-user --keep-caps --mount bash -ec 'mount --bind "$RUN/tmp" /tmp; for d in $COVER; do mount --bind "$RUN/empty" "$d"; done; exec setpriv --ambient-caps=-all --inh-caps=-all bash -c start' <"$RUN/prompt.txt" >"$RUN/out.jsonl" 2>"$RUN/err.txt" && end=finished || end="exit $?"
echo "{\"end\":\"$end\",\"seconds\":$(echo "$(date +%s.%N) $s" | awk '{printf "%.0f", $1-$2}')}" >"$RUN/end.json"
kill $WATCH; systemctl --user stop "bench-$ID.scope" 2>/dev/null || true
rm -f "$RUN/home/.codex/auth.json"; unset CLAUDE_CODE_OAUTH_TOKEN

# 5. Stop swarmd, look at the result, and count.
sudo kill "$PID"; while kill -0 "$PID" 2>/dev/null || [ -d "/proc/$PID" ]; do sleep .1; done
unset GIT_TRACE2_EVENT; "$HERE/score.sh" "$RUN" "$BASE" "$HIDDEN" "$HERE" "$TESTS" >"$RUN/score.json"
python3 "$HERE/count.py" "$RUN" >"$RUN/counts.json"
jq -r --arg s "$SETUP" '"\($s): \(.pass) of \(.of) hidden tests, \(.start) at the start"' "$RUN/score.json"; echo "$RUN"
