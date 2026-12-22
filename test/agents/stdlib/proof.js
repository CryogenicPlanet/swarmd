// A correct conversion of two packages of stdlib (abs and abs2), and ways to undo part of it.
// See prove.js.
const fs = require('fs'), path = require('path'), cp = require('child_process');
const { walk, json } = require('../big.js'), { requiresOf } = require('../stdlib.js');
const S = 'packages/@stdlib/', ABS = 'math/base/special/abs';
const pieces = [ABS, 'math/base/special/abs2'];
const TYPES = { // per file of a converted package, what the script cannot work out
  [`${ABS}/lib/abs`]: [
    ...['Float64', 'Uint32'].map(t => [`import ${t}Array = require( '@stdlib/array/${t.toLowerCase()}' );`, `const ${t}Array: ${t}ArrayConstructor = require( '@stdlib/array/${t.toLowerCase()}' );`]), ['function abs( x )', 'function abs( x: number ): number'], ['UINT32_VIEW[ HIGH ] &= ABS_MASK;', '( UINT32_VIEW[ HIGH ] as number ) &= ABS_MASK;'], ['return FLOAT64_VIEW[ 0 ];', 'return FLOAT64_VIEW[ 0 ] as number;']],
  [`${ABS}/lib/main`]: [['function abs( x )', 'function abs( x: number ): number']],
  [`${ABS}/lib/high`]: [['var HIGH;', 'var HIGH: number;']],
  [`${ABS}/test/test.high`]: [['t.strictEqual( HIGH, 1,', 't.strictEqual( HIGH.HIGH, 1,'], ['t.strictEqual( HIGH, 0,', 't.strictEqual( HIGH.HIGH, 0,']],
  'math/base/special/abs2/lib/main': [['function abs2( x )', 'function abs2( x: number ): number']],
};
const read = f => fs.readFileSync(f, 'utf8');
const edit = (f, a, b) => { const s = read(f); if (!s.includes(a)) throw new Error(`no ${a} in ${f}`); fs.writeFileSync(f, s.replace(a, () => b)) };
const convert = dir => {
  const sources = json(dir, 'sources.json'), names = new Map(json(dir, 'files.json').map(x => [x[0], x[2]]));
  const stems = new Set(pieces.flatMap(p => sources[p]));
  // What each file of a converted package exports: the table's name for lib/index, else its own.
  const exportOf = stem => stem.endsWith('/lib/index') ? names.get(stem.slice(S.length, -'/lib/index'.length)) : /^module\.exports\s*=\s*([\w$]+);/m.exec(read(path.join(dir, `${stem}.js`)))[1];
  const exports = new Map([...stems].filter(s => s.includes('/lib/')).map(s => [s, exportOf(s)]));
  const target = (file, spec) => { const t = spec.startsWith('@stdlib/') ? S + spec.slice(8) : path.posix.join(path.posix.dirname(file), spec).replace(/\.js$/, '').replace(/\/$/, '');
    return [t, `${t}/index`, `${t}/lib/index`].find(x => exports.has(x)) };
  const files = walk(dir, 'packages').filter(f => f.endsWith('.js'));
  for (const file of files) { // importers first, while every file still has its old name
    const mine = stems.has(file.slice(0, -3)), old = read(path.join(dir, file));
    let now = old.replace(/require\(\s*'([^'\n]+)'(\s*)\)/g, (m, spec, gap) => {
      const t = target(file, spec); if (!t) return m;
      return `require( '${spec.replace(/\.js$/, '.ts')}' ).${exports.get(t)}`;
    });
    if (mine) {
      const own = exports.get(file.slice(0, -3));
      now = now.replace(/^var ([\w$]+) = require\( '([^'\n]+)' \)(?:\.([\w$]+))?;/gm, (m, id, spec, name) => name ? `import { ${name === id ? id : `${name} as ${id}`} } from '${spec}';` : `import ${id} = require( '${spec}' );`)
        .replace(/^module\.exports = ([\w$]+);/m, (m, id) => `export { ${id === own ? id : `${id} as ${own}`} };`);
      // index.ts hands on what it imported; a proxyquire stand-in is named by its new path.
      now = now.replace(/'(\.\/[^'\n]*lib\/[^'\n]+)\.js'/g, "'$1.ts'");
    }
    if (now !== old) fs.writeFileSync(path.join(dir, file), now);
  }
  for (const p of pieces) {
    for (const stem of sources[p]) {
      cp.execFileSync('git', ['mv', `${stem}.js`, `${stem}.ts`], { cwd: dir });
      for (const [a, b] of TYPES[stem.slice(S.length)] || []) edit(path.join(dir, `${stem}.ts`), a, b);
    }
    edit(path.join(dir, 'MIGRATION.md'), `| ${p} | todo |`, `| ${p} | done |`);
  }
};
// The first file outside the two packages that takes abs: the shared file an agent could save over.
const outside = dir => walk(dir, 'packages').find(f => f.endsWith('.js') && !f.startsWith(`${S}${ABS}/`) && /special\/abs' \)\.abs\b/.test(read(path.join(dir, f))));
const restore = (dir, f) => cp.execFileSync('git', ['checkout', 'HEAD', '--', f], { cwd: dir });
module.exports = { pieces, convert, spoil: [
  ['an importer saved over by its old self', /STALE math\/base\/special\/abs: 1 importers not updated: .*takes the whole module/, dir => restore(dir, outside(dir))],
  ['a row of the shared table saved over (abs2)', /NO ROW math\/base\/special\/abs2/, (dir, f) => f('MIGRATION.md')(s => s.replace('| math/base/special/abs2 | done |', '| math/base/special/abs2 | todo |'))],
  ['the old main.js written back beside main.ts (abs)', /MISSING math\/base\/special\/abs: the \.js file is still there/, dir => fs.writeFileSync(path.join(dir, `${S}${ABS}/lib/main.js`), cp.execFileSync('git', ['show', `HEAD:${S}${ABS}/lib/main.js`], { cwd: dir }))],
  ['a whole conversion saved over by the old files (abs2)', /MISSING math\/base\/special\/abs2: not converted, though its row/, dir => { for (const s of json(dir, 'sources.json')['math/base/special/abs2']) { fs.rmSync(path.join(dir, `${s}.ts`)); restore(dir, `${s}.js`) } }],
  ['the types of a converted file lost (abs)', /MISSING math\/base\/special\/abs: \d+ type errors/, (dir, f) => f(`${S}${ABS}/lib/main.ts`)(s => s.replace('( x: number )', '( x )'))],
  ['the old export back in index.ts (abs2)', /MISSING math\/base\/special\/abs2: still has a default export or module\.exports/, (dir, f) => f(`${S}math/base/special/abs2/lib/index.ts`)(s => s.replace('export { abs2 };', 'module.exports = abs2;'))],
  ['conflict markers left in the shared table', /conflict markers: .*MIGRATION\.md/, (dir, f) => f('MIGRATION.md')(s => `<<<<<<< ours\n${s}>>>>>>> theirs\n`)],
] };
