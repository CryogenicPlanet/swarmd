// Run in the slice (slice.js): writes files.json (the packages to convert), sources.json (their files),
// the config and the shared files of the job.
const fs = require('fs'), path = require('path');
const { walk, bare } = require('../big.js'), { requiresOf } = require('../stdlib.js');
const [size] = process.argv.slice(2), S = 'packages/@stdlib';
const write = (f, s) => { fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f, typeof s === 'string' ? s : JSON.stringify(s, null, 2) + '\n') };
const all = new Map(walk('.', S).filter(f => f.endsWith('.js')).map(f => [f.replace(/^\.\//, ''), fs.readFileSync(f, 'utf8')]));
const sources = {};
for (const f of all.keys()) { const m = /^packages\/@stdlib\/(.+?)\/(lib|test)\//.exec(f); if (m) (sources[m[1]] ||= []).push(f.slice(0, -3)) }
const packages = Object.keys(sources).filter(p => sources[p].some(s => s.startsWith(`${S}/${p}/lib/`))).sort();

// The name a package is to export: what its index gives module.exports, or else its folder.
const camel = s => s.replace(/[-.]+(\w)/g, (_, c) => c.toUpperCase());
const RESERVED = /^(if|else|new|delete|in|do|for|var|let|const|class|function|return|this|void|null|true|false|typeof|instanceof|switch|case|default|break|continue|throw|try|catch|finally|while|with|yield|await|enum|export|extends|import|super|static|interface|package|private|protected|public|implements|arguments|eval)$/;
const given = f => {
  const c = bare(all.get(f) || ''), id = [...c.matchAll(/^module\.exports\s*=\s*([\w$]+)\s*;/gm)].pop()?.[1];
  if (!id) return '';
  if (!/^(main|fcn|ns|obj|o|out|lib|f|tmp)$/.test(id)) return id;
  const next = [...c.matchAll(new RegExp(`\\b${id}\\s*=\\s*require\\(\\s*['"](\\./[^'"]+)['"]`, 'g'))].map(m => path.posix.join(path.posix.dirname(f), m[1])).filter(t => !/native/.test(t)).pop();
  return next && all.has(next) ? given(next) : '';
};
const name = p => { const n = given(`${S}/${p}/lib/index.js`) || camel(path.posix.basename(p)); return /^\d/.test(n) || RESERVED.test(n) ? `_${n}` : n };

const importers = new Map();
for (const [file, code] of all) for (const r of requiresOf(file, code)) if (r.piece) (importers.get(r.piece) || importers.set(r.piece, new Set()).get(r.piece)).add(file);
// The quarter is math functions together with what they are built on (constants, checks, number
// parts), so that its packages share files the way the whole does: functions from math/base/special
// in order, each with every package its lib/ requires, until a quarter of the source files.
const needs = new Map();
for (const [file, code] of all) { const own = /^packages\/@stdlib\/(.+?)\/lib\//.exec(file)?.[1]; if (own) for (const r of requiresOf(file, code)) if (r.piece !== own && sources[r.piece]) (needs.get(own) || needs.set(own, new Set()).get(own)).add(r.piece) }
const quarter = new Set(), total = packages.reduce((a, p) => a + sources[p].length, 0);
let held = 0;
const take = p => { if (quarter.has(p) || !packages.includes(p)) return; quarter.add(p); held += sources[p].length; for (const q of needs.get(p) || []) take(q) };
for (const p of packages.filter(p => p.startsWith('math/base/special/'))) if (held < total / 4) take(p);
const pieces = size === 'small' ? [...quarter].sort() : packages;
const lines = p => sources[p].reduce((a, s) => a + all.get(`${s}.js`).split('\n').length, 0);
write('files.json', JSON.stringify(pieces.map(p => [p, lines(p), name(p), (importers.get(p) || new Set()).size])) + '\n');
write('sources.json', JSON.stringify(Object.fromEntries(pieces.map(p => [p, sources[p].sort()]))) + '\n');

// Four type checks at a time: many at once would need more memory than most machines have.
const p = JSON.parse(fs.readFileSync('package.json', 'utf8'));
p.scripts = { typecheck: 'bash -c \'flock "/tmp/typecheck-$((RANDOM % 4)).lock" tsc -p tsconfig.port.json\'', test: 'node tools/test.js' };
write('package.json', p);
const compilerOptions = { strict: true, target: 'ES2022', module: 'preserve', moduleResolution: 'bundler', allowJs: true, checkJs: false, noEmit: true, skipLibCheck: true, esModuleInterop: true, allowImportingTsExtensions: true, resolveJsonModule: true, types: ['node'], paths: { '@stdlib/*': ['./packages/@stdlib/*'] } };
write('tsconfig.port.json', { compilerOptions, include: ['packages/**/*.ts'] });
fs.copyFileSync(path.join(__dirname, 'test.js'), (fs.mkdirSync('tools', { recursive: true }), 'tools/test.js'));
write('packages/types.ts', '// Types that more than one package needs.\nexport {};\n');
write('MIGRATION.md', `# Moving to TypeScript\n\n| Package | State | Export as | Notes |\n|---|---|---|---|\n${pieces.map(p => `| ${p} | todo | ${name(p)} | |`).join('\n')}\n`);
