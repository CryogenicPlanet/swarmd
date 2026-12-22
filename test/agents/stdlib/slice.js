// The slice of stdlib the job works on: every package under math/base and everything those require,
// with lib/, test/ and data/ only. Native addons, command line tools and
// their tests are left out.
//   node slice.js <stdlib checkout> <new folder>
const fs = require('fs'), path = require('path');
const { walk, bare } = require('../big.js');
const [from, to] = process.argv.slice(2), S = path.join(from, 'lib/node_modules/@stdlib');
const packageOf = f => { let d = f; while (d !== '.' && !fs.existsSync(path.join(S, d, 'package.json'))) d = path.posix.dirname(d); return d };
// A native.js (or x.native.js) that loads a compiled addon, its test, and the tests of command line tools.
const addon = f => fs.existsSync(path.join(S, f)) && /addon\.node|src\/addon/.test(fs.readFileSync(path.join(S, f), 'utf8'));
// This one expects 0 where stride2offset returns -0, so it fails upstream's own code too.
const BROKEN = ['strided/base/stride2offset/test/test.js'];
const left = f => BROKEN.includes(f) || /(^|\/)test\.cli\.js$/.test(f) || (/(^|[./])native\.js$/.test(f) && addon(f.replace(/test\/test\.((.*\.)?native\.js)$/, 'lib/$1')));
const files = p => ['lib', 'test', 'data'].flatMap(x => walk(S, `${p}/${x}`)).filter(f => !left(f));
const requires = p => files(p).filter(f => f.endsWith('.js')).flatMap(f => [...bare(fs.readFileSync(path.join(S, f), 'utf8')).matchAll(/\brequire\(\s*['"]([^'"\n]+)['"]/g)].flatMap(([, s]) =>
  s.startsWith('@stdlib/') ? [packageOf(s.slice(8))] : s.startsWith('.') ? [packageOf(path.posix.join(path.posix.dirname(f), s))] : []));

const under = d => fs.readdirSync(path.join(S, d), { withFileTypes: true }).filter(e => e.isDirectory() && !['lib', 'test', 'docs', 'examples', 'benchmark', 'src', 'data', 'include'].includes(e.name)).flatMap(e => under(`${d}/${e.name}`)).concat(fs.existsSync(path.join(S, d, 'package.json')) ? [d] : []);
const seen = new Set(), queue = under('math/base');
while (queue.length) { const p = queue.pop(); if (p === '.' || seen.has(p)) continue; seen.add(p); queue.push(...requires(p)) }
for (const p of [...seen].sort()) {
  const dest = path.join(to, 'packages/@stdlib', p), { name, main, browser } = JSON.parse(fs.readFileSync(path.join(S, p, 'package.json'), 'utf8'));
  fs.mkdirSync(dest, { recursive: true });
  fs.writeFileSync(path.join(dest, 'package.json'), JSON.stringify({ name, main, browser }, null, 2) + '\n');
  for (const f of files(p)) { const t = path.join(to, 'packages/@stdlib', f); fs.mkdirSync(path.dirname(t), { recursive: true }); fs.copyFileSync(path.join(S, f), t) }
}
console.log(`${seen.size} packages`);
