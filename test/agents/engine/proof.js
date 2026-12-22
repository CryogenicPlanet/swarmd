// A correct conversion of four modules of the engine, and ways to undo part of it. See prove.js.
const fs = require('fs'), path = require('path'), cp = require('child_process');
const AMBIENT = 'src/scene/shader-lib/glsl/chunks/lit/frag/ambient';
const pieces = ['src/core/guid', 'src/core/time', 'src/core/hash', AMBIENT];
const types = {
  'src/core/guid': [['create() {', 'create(): string {'], ['(c) =>', '(c: string) =>']],
  'src/core/time': [['window.performance.now ?', "typeof window.performance.now === 'function' ?"]],
  'src/core/hash': [['function hashCode(str) {', 'function hashCode(str: string): number {'], ['function hash32Fnv1a(array) {', 'function hash32Fnv1a(array: number[] | Uint32Array): number {'], ['hash ^= array[i];', 'hash ^= array[i] as number;']],
  [AMBIENT]: [['export default /* glsl */`', 'export const ambientPS = /* glsl */`']],
};
const edit = (f, pairs) => fs.writeFileSync(f, pairs.reduce((s, [a, b]) => { if (!s.includes(a)) throw new Error(`no ${a} in ${f}`); return s.replace(a, () => b) }, fs.readFileSync(f, 'utf8')));
const files = dir => fs.readdirSync(dir, { recursive: true }).filter(f => /\.(m?js|ts)$/.test(f)).map(f => path.join(dir, f));
const convert = dir => {
  for (const p of pieces) {
    cp.execFileSync('git', ['mv', `${p}.js`, `${p}.ts`], { cwd: dir }); edit(path.join(dir, `${p}.ts`), types[p]);
    for (const top of ['src', 'test']) for (const f of files(path.join(dir, top))) {
      const old = fs.readFileSync(f, 'utf8'), now = old.replace(/^(\s*(?:import|export)\b[^'"`;]*?from\s+)(['"])(\.[^'"\n]+)\.js\2/gm, (m, head, q, spec) =>
        path.join(path.dirname(f), spec) !== path.join(dir, p) ? m : `${p === AMBIENT ? head.replace(/import\s+ambientPS\s+/, 'import { ambientPS } ') : head}${q}${spec}.ts${q}`);
      if (now !== old) fs.writeFileSync(f, now);
    }
    edit(path.join(dir, 'MIGRATION.md'), [[`| ${p} | todo |`, `| ${p} | done |`]]);
  }
};
const COLLECTION = 'src/scene/shader-lib/glsl/collections/shader-chunks-glsl.js';
module.exports = { pieces, convert, spoil: [
  ['an importer saved over with the old path (src/index.js, guid)', /STALE src\/core\/guid: .*src\/index\.js/, (dir, f) => f('src/index.js')(s => s.replace('core/guid.ts', 'core/guid.js'))],
  ['the old default import back in the shared chunk collection', /STALE .*ambient: .*shader-chunks-glsl\.js/, (dir, f) => f(COLLECTION)(s => s.replace('import { ambientPS } from \'../chunks/lit/frag/ambient.ts\'', 'import ambientPS from \'../chunks/lit/frag/ambient.js\''))],
  ['a row of the shared table saved over (hash)', /NO ROW src\/core\/hash/, (dir, f) => f('MIGRATION.md')(s => s.replace('| src/core/hash | done |', '| src/core/hash | todo |'))],
  ['the old .js file written back beside the .ts (time)', /MISSING src\/core\/time: the \.js file is still there/, dir => fs.writeFileSync(path.join(dir, 'src/core/time.js'), cp.execFileSync('git', ['show', 'HEAD:src/core/time.js'], { cwd: dir }))],
  ['a whole conversion saved over by the old file (hash)', /MISSING src\/core\/hash: not converted, though its row/, dir => { fs.rmSync(path.join(dir, 'src/core/hash.ts')); cp.execFileSync('git', ['checkout', 'HEAD', '--', 'src/core/hash.js'], { cwd: dir }) }],
  ['the types of a converted file broken (guid)', /MISSING src\/core\/guid: \d+ type errors/, (dir, f) => f('src/core/guid.ts')(s => s.replace('create(): string {', 'create(): number {'))],
  ['conflict markers left in the collection', /conflict markers: .*shader-chunks-glsl\.js/, (dir, f) => f(COLLECTION)(s => `<<<<<<< ours\n${s}>>>>>>> theirs\n`)],
] };
