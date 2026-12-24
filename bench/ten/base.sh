#!/usr/bin/env bash
# Makes the project: marked, without the build and the tests that need packages. Usage: base.sh <folder> [lint]   lint: with marked's own ESLint setup
set -euo pipefail; HERE=$(cd "$(dirname "$0")" && pwd); D=$1; T=$(mktemp -d "$D.XXXX")
git clone -q --depth 1 -c advice.detachedHead=false -b v18.4.4 https://github.com/markedjs/marked "$T/m"
mkdir -p "$T/b/test/unit"; cp "$T"/m/LICENSE* "$T/b"; cp -r "$T/m/src" "$T/m/tsconfig.json" "$T/b"
for t in Hooks Lexer marked instance; do sed "s|'../../lib/marked.esm.js'|'../../src/marked.ts'|" "$T/m/test/unit/$t.test.js" >"$T/b/test/unit/$t.test.js"; done; cp "$T/m/test/unit/utils.js" "$T/b/test/unit"
cat >"$T/b/package.json" <<'J'
{
  "name": "marked",
  "version": "18.4.4",
  "description": "A markdown parser built for speed",
  "type": "module",
  "exports": "./src/marked.ts",
  "license": "MIT",
  "scripts": { "test": "node --test --test-reporter=dot test/*.test.js test/unit/*.test.js" }
}
J
printf '# marked\n\nA Markdown parser. Node runs the TypeScript in `src/` as it is, so there is no build step.\n\nRun the tests with `npm test`. `test/specs.test.js` compares the output for the CommonMark and GFM examples with what it was.\n' >"$T/b/README.md"
cat >"$T/snap.mjs" <<'J'
import fs from 'node:fs'; const [root] = process.argv.slice(2); const { Marked } = await import(`${root}/src/marked.ts`); const out = [];
for (const [d, o] of [['commonmark', { gfm: false }], ['gfm', { gfm: true }]]) for (const f of fs.readdirSync(`${root}/test/specs/${d}`)) if (f.endsWith('.json')) for (const t of JSON.parse(fs.readFileSync(`${root}/test/specs/${d}/${f}`))) out.push([t.markdown, o]);
for (const f of fs.readdirSync(`${root}/test/specs/original`)) if (f.endsWith('.md')) out.push([fs.readFileSync(`${root}/test/specs/original/${f}`, 'utf8').replace(/^---[^]*?---\n/, ''), {}]);
console.log(JSON.stringify(out.map(([m, o]) => [m, o, new Marked(o).parse(m)]), null, 1));
J
node "$T/snap.mjs" "$T/m" >"$T/b/test/specs.json"; cp "$T/b/test/specs.json" "$HERE/snapshot.json"
cat >"$T/b/test/specs.test.js" <<'J'
import { it } from 'node:test';
import assert from 'node:assert';
import fs from 'node:fs';
import { Marked } from '../src/marked.ts';

const examples = JSON.parse(fs.readFileSync(new URL('./specs.json', import.meta.url), 'utf8'));
it('gives the same HTML as before for the CommonMark and GFM examples', () => {
  for (const [markdown, options, html] of examples) assert.strictEqual(new Marked(options).parse(markdown), html);
});
J
if [ "${2:-}" = lint ]; then
  ( cd "$T/b"; sed -i 's|"scripts": { |"scripts": { "lint": "eslint --fix", |' package.json; echo node_modules/ >.gitignore; sed "s|'\*\*/lib'|'**/.worktrees', &|" "$T/m/eslint.config.js" >eslint.config.js
    npm i -D --ignore-scripts --no-audit --no-fund @markedjs/eslint-config@1.0.14 eslint@10 >/dev/null; sed -i 's|Run the tests with `npm test`.|Run the tests with `npm test`, and ESLint with `npm run lint`, which also fixes the formatting.|' README.md; npx eslint --fix )
fi
( cd "$T/b"; git init -q -b main; git add -A; git -c user.name=bench -c user.email=bench@localhost commit -qm marked ); mv "$T/b" "$D"; rm -rf "$T"
