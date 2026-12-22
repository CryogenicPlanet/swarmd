#!/usr/bin/env bash
# proj/express -> proj/express-big: formatted, for fmt.sh and cost.sh.
set -e; cd "$(dirname "$0")/.."; H=$PWD
[ -d proj/express ] || { git clone -q --depth 1 -b 4.21.2 https://github.com/expressjs/express proj/express; (cd proj/express && npm i --no-audit --no-fund >/dev/null 2>&1); }
rm -rf proj/express-big; cp -a --reflink=auto proj/express proj/express-big; cd proj/express-big
npm i --no-save --no-audit --no-fund prettier@3 mocha@11 >/dev/null 2>&1; ls node_modules/.bin | grep -cE '^(prettier|mocha)$'
printf 'singleQuote: true\n' >.prettierrc
npx prettier --write lib >/dev/null; git add -A; git -c user.name=lab -c user.email=lab@localhost commit -qm base
