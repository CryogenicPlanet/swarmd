#!/usr/bin/env bash
# Ten Claude Code sessions, started at the same moment, that don't know about each other. Each adds one feature to the same project.
# Usage: BATCH=name run.sh <plain|worktrees|swarmd|swarmd-skill>     LINT=1  the project also has marked's own `npm run lint`, which is `eslint --fix`
#   plain      all ten in one folder                 swarmd   all ten in one folder, with swarmd running. The sessions aren't told
#   swarmd-skill  the same, and the swarmd skill is installed in the project. The prompts don't mention it
#   worktrees  each in its own git worktree, and an eleventh session merges them at the end
set -euo pipefail
HERE=$(cd "$(dirname "$0")" && pwd); SWARMD=$(realpath "$HERE/../../target/release/swarmd"); SETUP=$1
: "${BATCH:?give the batch a name}" "${DIR:=$HOME/bench-runs}" "${LIMIT:=60}" "${FAKE:=}" "${LINT:=}"; TOOL=claude; source "$HERE/../claude.sh"
case $SETUP in plain|worktrees|swarmd|swarmd-skill) ;; *) echo "plain, worktrees, swarmd or swarmd-skill"; exit 1;; esac
exec 9>"$DIR.lock"; flock 9
BASE=$DIR/marked${LINT:+-lint}; [ -d "$BASE" ] || bash "$HERE/base.sh" "$BASE" ${LINT:+lint}
ID=r$(date +%s | tail -c 7); RUN=$DIR/$BATCH/$ID; WORK=$RUN/marked; mkdir -p "$RUN"/{tmp,empty,at,git}; cp -a --reflink=auto "$BASE" "$WORK"; cd "$WORK"
NAMES=$(node -e 'import(process.argv[1]).then(m=>console.log(Object.keys(m.default).join(" ")))' "$HERE/features.mjs")
printf '[user]\nname = bench\nemail = bench@localhost\n' >"$RUN/gitconfig"; export GIT_CONFIG_GLOBAL=$RUN/gitconfig
for n in $NAMES; do
  node -e 'import(process.argv[1]).then(m=>{const t=require("fs").readFileSync(process.argv[2],"utf8");process.stdout.write(t.replaceAll("OPTION",process.argv[3]).replace("FEATURE",()=>m.default[process.argv[3]].ask))})' "$HERE/features.mjs" "$HERE/prompt.md" "$n" >"$RUN/$n.prompt.txt"
  [ -z "$LINT" ] || sed -i 's/your tests and `npm test` pass/your tests, `npm run lint` and `npm test` pass/' "$RUN/$n.prompt.txt"
  if [ "$SETUP" = worktrees ]; then git worktree add -q -b "$n" ".worktrees/$n"; fi
done
[ "$SETUP" != worktrees ] || echo /.worktrees/ >>.git/info/exclude
if [ "$SETUP" = swarmd-skill ]; then mkdir -p "$SKILL_DIR" "$DIR/bin"; cp "$HERE/../../skill/swarmd/SKILL.md" "$SKILL_DIR/"; echo /.claude/ >>.git/info/exclude; ln -sf "$SWARMD" "$DIR/bin/swarmd"; export PATH=$DIR/bin:$PATH; fi
PID=
if [ "$SETUP" != worktrees ]; then
  # swarmd writes down every save. With SWARM_WATCH it only does that, and changes nothing.
  sudo env SWARM_TRACE=1 $([[ $SETUP = swarmd* ]] || echo SWARM_WATCH=1) "$SWARMD" watch "$WORK" >"$RUN/swarmd.log" 2>&1 &
  until grep -qs "^swarmd: watching" "$RUN/swarmd.log"; do sleep .1; done; PID=$(pgrep -f "^$SWARMD watch $WORK\$")
fi
clean_home
export COVER="$HERE $(ls -d "$DIR"/marked*) $(find "$DIR" -mindepth 2 -maxdepth 2 -type d -path "*/r[0-9]*" ! -path "$RUN" | tr '\n' ' ')" RUN MODEL EFFORT FAKE LIMIT; export -f start
one() { # one session: its name, its folder. The prompt is in <name>.prompt.txt
  local n=$1 s; mkdir -p "$RUN/home-$n"; cd "$2"; s=$(date +%s.%N)
  if [ -n "$FAKE" ]; then "$FAKE" "$n" >"$RUN/$n.jsonl" 2>&1 || true; else
  CLAUDE_CONFIG_DIR=$RUN/home-$n systemd-run --user --scope -q --unit="ten-$ID-$n" timeout "${LIMIT}m" unshare --user --map-current-user --keep-caps --mount \
    bash -ec 'mount --bind "$RUN/tmp" /tmp; for d in $COVER; do mount --bind "$RUN/empty" "$d"; done; exec setpriv --ambient-caps=-all --inh-caps=-all bash -c start' \
    <"$RUN/$n.prompt.txt" >"$RUN/$n.jsonl" 2>"$RUN/$n.err.txt" || echo "$n ended with $?" >>"$RUN/problems.txt"; fi
  echo "{\"name\":\"$n\",\"start\":$s,\"end\":$(date +%s.%N)}" >>"$RUN/sessions.jsonl"
}
# A copy of the project every 10 seconds, to see later when each feature worked.
( t=0; while sleep 10; do t=$((t + 10)); mkdir -p "$RUN/at/$t"; cp -r --reflink=auto "$WORK/src" "$RUN/at/$t/" 2>/dev/null || true; done ) & COPIES=$!
s=$(date +%s.%N); T0=$s; jobs=()
for n in $NAMES; do if [ "$SETUP" = worktrees ]; then one "$n" "$WORK/.worktrees/$n" & else one "$n" "$WORK" & fi; jobs+=($!); done
wait "${jobs[@]}"; mid=$(date +%s.%N)
if [ "$SETUP" = worktrees ]; then
  for n in $NAMES; do node "$HERE/score.mjs" "$WORK/.worktrees/$n" >"$RUN/$n.alone.json"; git -C ".worktrees/$n" add -A; git -C ".worktrees/$n" commit -qm "Add $n" || true; done
  sed "s/BRANCHES/$(echo $NAMES | sed 's/ /, /g; s/[a-z]*/`&`/g; s/``//g')/" "$HERE/merge.md" >"$RUN/merge.prompt.txt"
  mid2=$(date +%s.%N); one merge "$WORK"
else mid2=$mid; fi
end=$(date +%s.%N); kill $COPIES; unset CLAUDE_CODE_OAUTH_TOKEN
if [ -n "$PID" ]; then sudo kill "$PID"; while [ -d "/proc/$PID" ]; do sleep .1; done; fi
node "$HERE/score.mjs" "$WORK" >"$RUN/score.json"
( cd "$WORK"; npm test >"$RUN/npmtest.txt" 2>&1 && echo pass || echo fail ) >"$RUN/npmtest.result"
jq -n --arg id "$ID" --arg batch "$BATCH" --arg lint "$LINT" --arg setup "$SETUP" --arg tool claude --arg model "$MODEL" --arg effort "$EFFORT" --arg version "$(version)" --arg swarmd "$("$SWARMD" --version)" \
  --argjson t0 "$T0" --argjson sessions "$(awk "BEGIN{print $mid-$s}")" --argjson merge "$(awk "BEGIN{print $end-$mid2}")" '$ARGS.named' >"$RUN/run.json"
python3 "$HERE/count.py" "$RUN" >"$RUN/counts.json"; cat "$RUN/counts.json"; echo "$RUN"
