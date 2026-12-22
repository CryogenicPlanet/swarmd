// Run in a clone of playcanvas/engine: .ts and .js files side by side, and the shared files of the job.
// Writes files.json (the pieces), exports.json (what each must go on exporting) and the config.
const fs = require('fs'), path = require('path');
const { walk } = require('../big.js'), { imports, exported } = require('../engine.js');
const [size] = process.argv.slice(2);
const write = (f, s) => fs.writeFileSync(f, typeof s === 'string' ? s : JSON.stringify(s, null, 2) + '\n');
const SMALL = /^src\/(core|platform)\/|^src\/scene\/shader-lib\/glsl\/chunks\/(common|lit|standard)\//;
const all = new Map([...walk('.', 'src'), ...walk('.', 'test')].filter(f => /\.m?js$/.test(f)).map(f => [f.replace(/^\.\//, ''), fs.readFileSync(f, 'utf8')]));
const src = [...all.keys()].filter(f => f.startsWith('src/') && f.endsWith('.js')).sort();

// A default export gets the name its importers already use for it.
const local = {};
for (const [file, code] of all) for (const m of code.matchAll(/^import\s+([\w$]+)\s+from\s+['"](\.[^'"]+)['"]/gm)) {
  const to = path.posix.join(path.posix.dirname(file), m[2]); ((local[to] ||= {})[m[1]] ||= []).push(file) }
const camel = s => s.replace(/[-.]+(\w)/g, (_, c) => c.toUpperCase());
const name = f => /^export default\b/m.test(all.get(f)) ? Object.entries(local[f] || {}).sort((a, b) => b[1].length - a[1].length || (a[0] < b[0] ? -1 : 1))[0]?.[0] || camel(path.basename(f, '.js')) + (/\/vert\//.test(f) ? 'VS' : 'PS') : '';

const importers = new Map();
for (const [file, code] of all) for (const i of imports(file, code)) (importers.get(i.to) || importers.set(i.to, new Set()).get(i.to)).add(file);
const pieces = src.filter(f => size !== 'small' || SMALL.test(f));
write('files.json', JSON.stringify(pieces.map(f => [f.slice(0, -3), all.get(f).split('\n').length, name(f), (importers.get(f.slice(0, -3)) || new Set()).size])) + '\n');
write('exports.json', JSON.stringify(Object.fromEntries(pieces.map(f => [f.slice(0, -3), name(f) ? [name(f)] : [...exported(all.get(f))]]))) + '\n');

const p = JSON.parse(fs.readFileSync('package.json', 'utf8'));
// Four type checks at a time: 24 at once would need more memory than most machines have.
Object.assign(p.scripts, { typecheck: 'bash -c \'flock "/tmp/typecheck-$((RANDOM % 4)).lock" tsc -p tsconfig.port.json\'',
  test: 'mocha --parallel --jobs 4 --recursive test --ignore "test/assets/scripts/*.js" --ignore "test/bundles/**" --ignore test/webgpu-device.mjs --ignore test/webgpu-shims.mjs' });
write('package.json', p);
write('.mocharc.json', { 'node-option': ['expose-gc', 'import=tsx'], require: ['test/fixtures.mjs'], timeout: 30000 });
const compilerOptions = { strict: true, target: 'ES2022', useDefineForClassFields: true, module: 'ESNext', moduleResolution: 'bundler', allowJs: true, checkJs: false, noEmit: true, skipLibCheck: true, allowImportingTsExtensions: true, verbatimModuleSyntax: true, erasableSyntaxOnly: true, types: ['@webgpu/types', 'node', 'webxr'] };
write('tsconfig.port.json', { compilerOptions, include: ['src'] });
// Several test runs at once share the asset server's port instead of failing on it.
const fx = fs.readFileSync('test/fixtures.mjs', 'utf8'), shared = fx.replace('server.listen(3210, () => {', 'server.listen({ port: 3210, reusePort: true }, () => {');
if (shared === fx) throw new Error('test/fixtures.mjs has changed: no server.listen(3210');
write('test/fixtures.mjs', shared);
write('src/types.ts', '// Types that more than one file needs.\n');
write('MIGRATION.md', `# Moving to TypeScript\n\n| File | State | Export as | Notes |\n|---|---|---|---|\n${pieces.map(f => `| ${f.slice(0, -3)} | todo | ${name(f)} | |`).join('\n')}\n`);
