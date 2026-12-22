#!/usr/bin/env bash
# proj/express -> proj/express-big: formatted, with the pieces the 24 jobs expect.
set -e; cd "$(dirname "$0")/../.."; H=$PWD; rm -rf proj/express-big; cp -a --reflink=auto proj/express proj/express-big; cd proj/express-big
npm i --no-save --no-audit --no-fund prettier@3 mocha@11 jscodeshift >/dev/null 2>&1; ls node_modules/.bin | grep -cE '^(prettier|mocha|jscodeshift)$'
printf 'singleQuote: true\n' >.prettierrc; mkdir -p tools lib/plugins; cp "$H/test/agents/migrate.js" tools/
printf "'use strict';\n\nmodule.exports = function trace(name) { trace.calls = (trace.calls || 0) + 1; };\n" >lib/trace.js
printf "'use strict';\n\n// One line per plugin.\nmodule.exports = {\n  // plugins\n};\n" >lib/plugins/index.js
sed -i "0,/^var vary = .*/s//&\nvar trace = require('.\/trace');/" lib/response.js
sed -i "0,/^var .*require.*/s//&\nvar trace = require('.\/trace');/" lib/application.js
sed -i "0,/^var .*require.*/s//&\nvar trace = require('..\/trace');/" lib/router/index.js
printf 'unreleased\n==========\n\n  * start the plugin list\n\n%s\n' "$(cat History.md)" >History.md
npx prettier --write lib >/dev/null; git add -A; git -c user.name=lab -c user.email=lab@localhost commit -qm base
node "$H/test/agents/jobs.js" check . | head -3
