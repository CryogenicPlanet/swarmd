#!/usr/bin/env bash
# proj/port-<size>: mathjs at a fixed commit, ready to be moved to TypeScript.
#   small   112 files of src/function     mid   all of src/function      all   all of src
set -e; cd "$(dirname "$0")/../.."; H=$PWD; PATH=$H/npm/bin:$PATH; mkdir -p proj; O=$H/proj/port-src
if [ ! -d "$O/node_modules/tsx" ]; then rm -rf "$O"; mkdir "$O"; cd "$O"
  git init -q -b main; git fetch -q --depth 1 https://github.com/josdejong/mathjs.git b4e83bebb5411630b2278fb9e4737f1999e693ae; git reset -q --hard FETCH_HEAD
  npm i --no-audit --no-fund --ignore-scripts -D tsx@4 typescript@7 @types/node@24 >"$H/proj/npm.log" 2>&1 || { tail -5 "$H/proj/npm.log"; exit 1; }; fi
for size in ${1:-small mid all}; do
  P=$H/proj/port-$size; rm -rf "$P"; cp -a --reflink=auto "$O" "$P"; cd "$P"
  case $size in all) d=(src);; mid) d=(src/function);; small) d=(src/function/{relational,logical,bitwise,probability,set,statistics,string,trigonometry,unit,signal,special,geometry,combinatorics,complex,fraction});; esac
  git ls-files "${d[@]}" | grep '\.js$' | xargs wc -l | node -p 'JSON.stringify(require("fs").readFileSync(0,"utf8").trim().split("\n").map(l=>l.trim().split(/\s+/)).filter(l=>l[1]!=="total").map(([n,f])=>[f.replace(/\.js$/,""),+n]))' >files.json
  node "$H/test/agents/port/setup.js"; cp "$H/test/agents/port/AGENTS.md" .; ln -sf AGENTS.md CLAUDE.md
  printf 'node_modules\n.swarm\n' >>.gitignore; npm run -s format; npm run -s typecheck; git add -A; git -c user.name=lab -c user.email=lab@localhost commit -qm base
  echo "$size: $(node -p 'const f=require("./files.json"); f.length+" files, "+f.reduce((a,b)=>a+b[1],0)+" lines"'), $(npx mocha test/unit-tests 2>&1 | grep passing)"; done
