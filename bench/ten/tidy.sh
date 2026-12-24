#!/usr/bin/env bash
# tidy.sh <changes> <out>: the ten changes for a project that uses Prettier. The project is formatted, and new lines have double quotes, which Prettier and ESLint put right.
set -euo pipefail; IN=$1 OUT=$2 TOOLS=$3; rm -rf "$OUT"; cp -r "$IN" "$OUT"; cd "$OUT"
for d in */; do printf '{"singleQuote":true,"printWidth":120}' >"$d/.prettierrc"; printf 'import s from "@stylistic/eslint-plugin";import p from "@typescript-eslint/parser";export default [{files:["src/**/*.ts"],languageOptions:{parser:p},linterOptions:{reportUnusedDisableDirectives:"off"},plugins:{s},rules:{"s/quotes":["error","single",{avoidEscape:true}]}}];' >"$d/eslint.config.js"; done
node "$TOOLS/prettier/bin/prettier.cjs" --log-level warn --write "$OUT"/*/src "$OUT"/*/test/unit
node --input-type=module - "$OUT" <<'J'
import fs from 'node:fs'; const out=process.argv[2]; let n=0;
for (const f of fs.readdirSync(out).filter(f=>f.endsWith('.files.json'))) { const name=f.slice(0,-11); for (const p of JSON.parse(fs.readFileSync(`${out}/${f}`))) { if(!p.startsWith('src/')) continue; const base=new Set(fs.readFileSync(`${out}/base/${p}`,'utf8').split('\n'));
  const lines=fs.readFileSync(`${out}/${name}/${p}`,'utf8').split('\n').map(l=>!base.has(l)&&!/["`\/\\*]/.test(l)&&(l.match(/'/g)??[]).length===2?(n++,l.replaceAll("'",'"')):l); fs.writeFileSync(`${out}/${name}/${p}`,lines.join('\n')); } } console.log('lines with double quotes:',n);
J
