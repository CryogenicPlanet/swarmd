#!/usr/bin/env bash
# proj/stdlib-<size>: math/base of stdlib at a fixed commit, with all it requires, ready for TypeScript.
#   all    every package of the slice     small   a quarter of them, from math/base/special
set -e; cd "$(dirname "$0")/../.."; H=$PWD; PATH=$H/npm/bin:$PATH; mkdir -p proj; O=$H/proj/stdlib-src
if [ ! -d "$O/node_modules/tsx" ]; then rm -rf "$O"; git init -q -b main "$O-full"; cd "$O-full"
  git remote add origin https://github.com/stdlib-js/stdlib.git; git sparse-checkout set lib/node_modules/@stdlib
  git fetch -q --depth 1 --filter=blob:none origin b2db051da06f7387f55c7b29e7c33cf7f00f4260; git checkout -q FETCH_HEAD
  cd "$H"; node test/agents/stdlib/slice.js "$O-full" "$O"; rm -rf "$O-full"; cd "$O"; git init -q -b main
  echo '{"name":"stdlib-slice","private":true}' >package.json
  npm i --no-audit --no-fund -E -D tsx@4.23.16 typescript@7.1.2 @types/node@24.19.5 tape@4.17.0 @types/tape@5.8.1 proxyquire@2.1.3 @types/proxyquire@1.3.31 debug@2.6.9 chai@3.5.0 semver@6.3.1 >"$H/proj/npm.log" 2>&1 || { tail -5 "$H/proj/npm.log"; exit 1; }; fi
for size in ${1:-small all}; do
  P=$H/proj/stdlib-$size; rm -rf "$P"; cp -a --reflink=auto "$O" "$P"; cd "$P"
  node "$H/test/agents/stdlib/setup.js" "$size"; cp "$H/test/agents/stdlib/AGENTS.md" .; ln -sf AGENTS.md CLAUDE.md
  printf 'node_modules\n' >.gitignore; npm run -s typecheck
  out=$(npm test --silent 2>&1) || { echo "$out" | head -80; echo "$out" | tail -4; exit 1; }
  n=$(echo "$out" | awk '$1=="#"&&$2=="pass"{print $3}' | tail -1); echo "{\"passing\":$n}" >base.json
  git add -A; git -c user.name=lab -c user.email=lab@localhost commit -qm base
  echo "$size: $(node -p 'const f=require("./files.json"), s=require("./sources.json"); f.length+" packages, "+Object.values(s).reduce((a,x)=>a+x.length,0)+" files, "+f.reduce((a,b)=>a+b[1],0)+" lines"'), $n assertions passing"; done
