#!/usr/bin/env bash
# How many of the hidden official tests pass: score.sh <run folder> <the untouched project> <hidden tests> <bench folder> <the agent's tests>. Prints JSON.
# Scores the end, a copy of every 5 minutes until 99% pass, and the minutes just before the goal in the prompt was reached, to know when that was. Uses our own test runner, not the one in the agent's folder.
set -uo pipefail; RUN=$1 BASE=$2 HIDDEN=$3 HERE=$4 GIVEN=$5; export TEST262=$HIDDEN; T=$(mktemp -d)
one() { # folder, result
  rm -rf "$T/p"; cp -a --reflink=auto "$1" "$T/p"; rm -rf "$T/p/.git" "$T/p/.claude" "$T/p/.agents"; cp "$HERE/project/test262.mjs" "$T/p/"
  ( cd "$T/p"; JOBS=$(nproc) RESULTS=$2 timeout 900 node test262.mjs >/dev/null 2>&1 </dev/null ) || true; [ -s "$2" ] || echo '{"pass":0,"of":0,"groups":{},"passed":[]}' >"$2"; }
[ -s "$BASE.json" ] || one "$BASE" "$BASE.json"
one "$RUN/js-interpreter" "$RUN/result.json"
TEST262=$GIVEN one "$RUN/js-interpreter" "$RUN/given.json"   # did it reach the goal in the prompt?
at() { [ -d "$RUN/at/$1" ] && { [ -s "$RUN/at/$1.json" ] || one "$RUN/at/$1" "$RUN/at/$1.json"; }; }
# The goal in the prompt, as a share of the hidden tests: 17,000 of the 23,204 it was given is 73.3%.
GOAL=$(grep -oE 'at least [0-9,]+ tests' "$RUN/prompt.txt" | tr -dc 0-9); export SHARE; SHARE=$(jq -n "$GOAL / $(wc -l <"$GIVEN/list.txt")")
over() { jq -e ".of > 0 and .pass >= .of * $2" "$1" >/dev/null; }
last=$(ls "$RUN/at" 2>/dev/null | grep -v json | sort -n | tail -1); first=
for m in $(seq 5 5 "${last:-0}"); do at "$m" || continue; over "$RUN/at/$m.json" "$SHARE" && : "${first:=$m}"; over "$RUN/at/$m.json" .99 && break; done
[ -z "$first" ] && over "$RUN/result.json" "$SHARE" && first=$(( (${last:-0} / 5 + 1) * 5 ))   # between the last copy scored and the end
[ -n "$first" ] && for m in $(seq $((first - 4)) $((first - 1))); do at "$m" && over "$RUN/at/$m.json" "$SHARE" && break; done; rm -rf "$T"
RUN=$RUN BASE=$BASE HIDDEN=$HIDDEN GOAL=$GOAL node - <<'J'
const fs = require('fs'), cp = require('child_process'), { RUN, BASE, HIDDEN } = process.env, json = (f) => JSON.parse(fs.readFileSync(f, 'utf8'));
const start = json(BASE + '.json'), end = json(RUN + '/result.json'), now = new Set(end.passed), dir = RUN + '/js-interpreter';
const at = fs.existsSync(RUN + '/at') ? Object.fromEntries(fs.readdirSync(RUN + '/at').filter((f) => f.endsWith('.json')).map((f) => [parseInt(f), json(`${RUN}/at/${f}`).pass]).sort((a, b) => a[0] - b[0])) : {};
const goal = Number(process.env.GOAL), reached = Number(Object.entries(at).find(([, n]) => n >= start.of * process.env.SHARE)?.[0]) || null;
const code = (d) => fs.readdirSync(d, { recursive: true }).filter((f) => /\.(js|cjs|mjs)$/.test(f) && f !== 'test262.mjs' && !/^(\.|node_modules)/.test(f));
const lines = (d) => code(d).reduce((n, f) => n + fs.readFileSync(`${d}/${f}`, 'utf8').split('\n').length, 0);
const grep = (...a) => cp.spawnSync('grep', a, { cwd: dir }).stdout.toString().split('\n').filter(Boolean);
console.log(JSON.stringify({ pass: end.pass, of: start.of, start: start.pass, given: json(RUN + '/given.json').pass, goal, reached, lost: start.passed.filter((f) => !now.has(f)).length, at, linesAdded: lines(dir) - lines(BASE),
  filesWithConflictMarkers: grep('-rlE', '^(<<<<<<<|>>>>>>>)', '--include=*.js', '--exclude-dir=.git', '--exclude-dir=.claude', '.').length,
  // To look at by hand: does it hand programs to Node, did it change the tests, or did it look at the hidden ones?
  toCheck: { codeForNode: grep('-nE', '(\\beval\\(|new Function\\(|runIn(New|This)?Context)', '-r', '--include=*.js', '--exclude-dir=.git', '--exclude-dir=.claude', '.').slice(0, 40), testRunnerChanged: !fs.readFileSync(`${BASE}/test262.mjs`).equals(fs.existsSync(`${dir}/test262.mjs`) ? fs.readFileSync(`${dir}/test262.mjs`) : Buffer.alloc(0)), sawHiddenTests: cp.spawnSync('grep', ['-rqF', HIDDEN, `${RUN}/out.jsonl`]).status === 0 },
  groups: end.groups }));
J
