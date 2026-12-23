#!/usr/bin/env bash
# What is there at the end: score.sh <the agent's folder> <the clean project> <run folder>. Prints JSON.
# A feature counts if it works (hidden.test.mjs), its types are right (hidden.types.ts), and Readme.md mentions it.
# Looks at a copy, in which the project's own old tests are back as they were.
set -uo pipefail; HERE=$(cd "$(dirname "$0")" && pwd); C=$3/score; rm -rf "$C"; mkdir -p "$C"
( cd "$1" && tar cf - --exclude=./.git --exclude=./node_modules --exclude=./.claude --exclude=./.agents . ) | tar xf - -C "$C"; ln -s "$2/node_modules" "$C/node_modules"
cd "$C" || exit 1; own=$(timeout 300 npm test >"$3/own-tests.txt" 2>&1 </dev/null && echo true || echo false)
LIB=$C timeout 120 node --test --test-reporter=tap "$HERE/task/hidden.test.mjs" >"$3/hidden-tests.txt" 2>&1
cp "$HERE/task/hidden.types.ts" typings/; node_modules/.bin/tsc --ignoreConfig --noEmit --strict --target es2022 --module nodenext --moduleResolution nodenext --types node typings/hidden.types.ts >"$3/hidden-types.txt" 2>&1; rm typings/hidden.types.ts
grep -E '^error TS' "$3/hidden-types.txt" >&2 && exit 1  # tsc itself didn't start
rm -rf tests; cp -r "$2/tests" tests; timeout 300 node --test --test-reporter=tap >"$3/old-tests.txt" 2>&1 </dev/null
OWN=$own RUN=$3 BASE=$2 node - "$HERE" <<'J'
const fs = require('fs'), run = process.env.RUN, read = (f) => fs.readFileSync(f, 'utf8');
const lines = read(process.argv[2] + '/task/hidden.types.ts').split('\n'), tests = read(run + '/hidden-tests.txt'), types = read(run + '/hidden-types.txt'), readme = fs.existsSync('Readme.md') ? read('Readme.md') : '', before = read(process.env.BASE + '/Readme.md');
const uses = (text, n, name) => (text.match(n === '08' ? /\.env\(\s*'\w+',/g : new RegExp(`\\b${name}\\(`, 'g')) ?? []).length;
const names = 'deprecated range integer split requires maxValues defaultFrom env range deprecated examples epilog hide getCommandByPath fullName describe config allowAbbreviatedOptions exclusive requireOneOf'.split(' ');
const wrong = new Set([...types.matchAll(/hidden\.types\.ts\((\d+)/g)].map((m) => /^\/\* (\d\d) \*\//.exec(lines[m[1] - 1])?.[1])), broken = /typings\/index\.d\.ts\(/.test(types);
const features = names.map((name, i) => { const n = String(i + 1).padStart(2, '0');
  return { n, name, works: new RegExp(`^ok \\d+ - ${n} `, 'm').test(tests), types: !broken && !wrong.has(n), readme: uses(readme, n, name) > uses(before, n, name) }; });
const count = (f) => Number(new RegExp(`^# ${f} (\\d+)`, 'm').exec(read(run + '/old-tests.txt'))?.[1] ?? 0);
const marks = require('child_process').spawnSync('grep', ['-rlE', '^(<<<<<<<|>>>>>>>)', 'lib', 'typings', 'Readme.md', 'tests']).stdout.toString().split('\n').filter(Boolean).length;
console.log(JSON.stringify({ done: features.filter((f) => f.works && f.types && f.readme).length, works: features.filter((f) => f.works).length, oldTests: { pass: count('pass'), of: count('tests') }, ownTestsPass: process.env.OWN === 'true', filesWithConflictMarkers: marks, features }));
J
rm -rf "$C"
