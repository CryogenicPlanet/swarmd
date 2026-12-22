#!/usr/bin/env bash
# proj/engine-<size>: the PlayCanvas engine at a fixed commit, ready to be moved to TypeScript.
#   all    every file of src (1432)     small   core, platform and part of the shader chunks (about a quarter)
set -e; cd "$(dirname "$0")/../.."; H=$PWD; PATH=$H/npm/bin:$PATH; mkdir -p proj; O=$H/proj/engine-src
if [ ! -d "$O/node_modules/tsx" ]; then rm -rf "$O"; mkdir "$O"; cd "$O"
  git init -q -b main; git fetch -q --depth 1 https://github.com/playcanvas/engine.git 6880e93fe7a5d5763e94e84bd2b2b39c5f70df0e; git reset -q --hard FETCH_HEAD
  { npm ci --no-audit --no-fund && npm i --no-audit --no-fund --legacy-peer-deps -D tsx@4.23.16 typescript@7.1.2; } >"$H/proj/npm.log" 2>&1 || { tail -5 "$H/proj/npm.log"; exit 1; }; fi
for size in ${1:-small all}; do
  P=$H/proj/engine-$size; rm -rf "$P"; cp -a --reflink=auto "$O" "$P"; cd "$P"
  find examples -mindepth 1 -maxdepth 1 ! -name assets -exec rm -rf {} +; find examples/assets -mindepth 1 -maxdepth 1 ! -name wasm -exec rm -rf {} +
  node "$H/test/agents/engine/setup.js" "$size"; cp "$H/test/agents/engine/AGENTS.md" .; ln -sf AGENTS.md CLAUDE.md
  printf 'node_modules\n' >>.gitignore; npm run -s typecheck
  out=$(npm test --silent 2>&1) || { echo "$out" | tail -40; exit 1; }
  n=$(echo "$out" | awk '$2=="passing"{print $1}'); echo "{\"passing\":$n}" >base.json
  git add -A; git -c user.name=lab -c user.email=lab@localhost commit -qm base
  echo "$size: $(node -p 'const f=require("./files.json"); f.length+" files, "+f.reduce((a,b)=>a+b[1],0)+" lines"'), $n tests passing"; done
