// A long refactor: the PlayCanvas engine from JavaScript to strict TypeScript, with import paths
// that name the .ts file and shader chunks as named exports. SIZE: JOB=engine-small|engine-all
// (chosen at prepare time). A piece is one file of src/. See big.js for the commands.
const path = require('path');
const { make, read, json, run, bare, esc } = require('./big.js');
// Every import of a module of the project: [clause, specifier]. Comments, so JSDoc types, do not count.
const IMPORT = /^[ \t]*((?:import|export)\b[^'"`;]*?\bfrom\s*|import\s*)['"](\.[^'"\n]+)['"]|(\bimport\(\s*)['"](\.[^'"\n]+)['"]/gm;
const imports = (file, code) => [...bare(code).matchAll(IMPORT)].map(m => ({ clause: m[1] || m[3], spec: m[2] || m[4], to: path.posix.join(path.posix.dirname(file), m[2] || m[4]).replace(/\.(js|ts)$/, ''), ext: path.posix.extname(m[2] || m[4]) }));
const exported = code => { const c = bare(code), n = new Set();
  for (const m of c.matchAll(/^export\s+(?:declare\s+)?(?:abstract\s+)?(?:async\s+)?(?:class|function\*?|const|let|var)\s+([\w$]+)/gm)) n.add(m[1]);
  for (const m of c.matchAll(/^export\s*\{([^}]*)\}/gm)) m[1].split(',').map(x => x.trim()).filter(x => x && !x.startsWith('type ')).forEach(x => n.add(x.split(/\s+as\s+/).pop()));
  return n };

module.exports = { imports, exported };
if (require.main === module) make({
  piece: 'file', counted: 'tests', roots: ['src', 'test'], old: /^export default\b/m,
  change: 'With it, an import names the file that is really there, so every importer of a converted file changes its path to end in .ts, and no module keeps a default export: where the table gives a name, export it under that name and change the importers to match.',
  pieceFiles: (dir, f) => [f],
  importers: (dir, all, files) => {
    const want = new Map(files.map(x => [x[0], x])), out = new Map();
    for (const [file, code] of all) for (const i of imports(file, code)) {
      const x = want.get(i.to); if (!x) continue;
      const problem = i.ext !== '.ts' ? `imports '${i.spec}'` : x[2] && !/^(import|export)\s*(type\s*)?\{[\s\S]*\}\s*from/.test(i.clause.trim()) ? 'default import' : '';
      const l = out.get(i.to) || out.set(i.to, []).get(i.to), had = l.find(y => y.file === file);
      if (!had) l.push({ file, problem }); else had.problem ||= problem;
    }
    return out;
  },
  extra: (dir, [f, , name], all) => {
    const now = exported(all.get(f + '.ts') || ''), gone = (json(dir, 'exports.json')[f] || []).filter(n => !now.has(n));
    return gone.length ? `no longer exports ${gone.slice(0, 5).join(', ')}` : '';
  },
  tests: dir => {
    const out = run(dir, 'npm', 'test', '--silent'), k = w => +(new RegExp(`^ +(\\d+) ${w}`, 'm').exec(out) || [0, 0])[1];
    return { passing: k('passing'), failing: k('failing'), note: k('passing') ? '' : 'WOULD NOT START: ' + (out.split('\n').find(l => /Error/.test(l)) || '').slice(0, 200), out: k('failing') ? out.slice(out.search(/^ +\d+ failing/m)).slice(0, 2500) : out.slice(-1500) };
  },
});
