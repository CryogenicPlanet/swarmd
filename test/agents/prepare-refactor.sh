#!/usr/bin/env bash
# proj/refactor: validator.js at a fixed commit, able to build from .ts and .js files.
set -e; cd "$(dirname "$0")/../.."; H=$PWD; PATH=$H/npm/bin:$PATH; rm -rf proj/refactor; mkdir -p proj/refactor; cd proj/refactor
git init -q -b main; git fetch -q --depth 1 https://github.com/validatorjs/validator.js.git 9ff342479591ca5a43cb30000195bcf55c1bbed9; git reset -q --hard FETCH_HEAD
cp "$H/test/agents/refactor/tsconfig.json" .; node "$H/test/agents/refactor/setup.js"; sed -i 's/^node_modules$/node_modules\n.swarm/' .gitignore
npm i --no-audit --no-fund --ignore-scripts -D typescript@5.9.3 @babel/preset-typescript@7 @rollup/plugin-node-resolve@16 @types/node@24 >/dev/null 2>&1
npm run typecheck >/dev/null; npm test 2>&1 | grep passing
git ls-files 'src/*.js' | xargs wc -l | node -p 'JSON.stringify(require("fs").readFileSync(0,"utf8").trim().split("\n").map(l=>l.trim().split(/\s+/)).filter(l=>l[1]!=="total").map(([n,f])=>[f.replace(/\.js$/,""),+n]))' >files.json
git add -A; git -c user.name=lab -c user.email=lab@localhost commit -qm base; git status --short; du -sh node_modules
