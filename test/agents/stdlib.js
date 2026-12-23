// A long refactor: a slice of stdlib (math/base and all it requires) from CommonJS JavaScript to
// strict TypeScript with named exports. SIZE: JOB=stdlib-small|stdlib-all (chosen at prepare time).
// A piece is one package: its lib/ and test/ files. See big.js for the commands.
const fs = require('fs'), path = require('path');
const { make, read, json, run, bare, esc } = require('./big.js');
const S = 'packages/@stdlib/';
// Every require or import of a module of a package: which package, which file of it, and the text around.
const REQUIRE = /(\brequire\(\s*|\bfrom\s*|\bproxyquire\(\s*)['"]((?:@stdlib\/|\.)[^'"\n]*)['"]/g;
const requiresOf = (file, code) => { const c = bare(code); return [...c.matchAll(REQUIRE)].flatMap(m => {
  const spec = m[2]; let t = spec.startsWith('@stdlib/') ? S + spec.slice(8) : path.posix.join(path.posix.dirname(file), spec);
  if (!t.startsWith(S) || /\.json$|\.native\.js$/.test(t)) return [];  // *.native.js: a compiled addon, made by the build
  const ext = /\.(js|ts)$/.exec(t)?.[0] || ''; t = t.slice(S.length, t.length - ext.length);
  const inside = /^(.+?)\/(lib|test)(\/.*)?$/.exec(t), piece = inside ? inside[1] : t;
  if (inside?.[2] === 'test') return [];
  return [{ spec, ext, piece, entry: !inside || !inside[3] || inside[3] === '/index', head: c.slice(Math.max(0, m.index - 300), m.index), tail: c.slice(m.index + m[0].length, m.index + m[0].length + 100), kind: m[1].trim().replace(/\($/, '') }];
}) };
// Why this import does not use the named export, or ''. `name` is null for a file inside a package.
const fault = (r, name) => {
  if (r.ext === '.js') return `requires '${r.spec}'`;
  if (r.kind === 'proxyquire' || /\bimport\s+type\s*\{[^{}]*\}\s*$/.test(r.head)) return '';  // types may come in a line of their own
  const braces = names => name === null || new RegExp(`(^|[{,])\\s*(type\\s+)?${esc(name)}\\s*([,:}]|\\bas\\b|$)`).test(names);
  if (r.kind === 'from') { const m = /(?:import|export)\s*(?:type\s*)?(\{[^{}]*\})\s*$/.exec(r.head); return !m ? 'default import' : braces(m[1]) ? '' : `does not import ${name}` }
  if (/\bimport\s+[\w$]+\s*=\s*$/.test(r.head)) return `import = require, not { ${name || '...'} }`;
  if (/\btypeof\s+import\b/.test(r.head)) return '';
  const after = /^\s*\)\s*\.\s*([\w$]+)/.exec(r.tail), before = /(\{[^{}]*\})\s*=\s*$/.exec(r.head);
  if (after) return name === null || after[1] === name ? '' : `takes .${after[1]}, not .${name}`;
  return before && braces(before[1]) ? '' : `takes the whole module${name ? `, not .${name}` : ''}`;
};

module.exports = { requiresOf };
if (require.main === module) {
  let sources;
  const stems = (dir, p) => (sources ||= json(dir, 'sources.json'))[p];
  make({
    piece: 'package', counted: 'assertions', roots: ['packages'], old: /\bmodule\.exports\b|^\s*exports\.\w+\s*=|^export default\b/m,
    change: 'A package is its lib/ and test/ files under packages/@stdlib. With it, CommonJS and default exports go: each converted package exports its value under the name in the table, and every file that requires it, in any package, changes to take that name.',
    pieceFiles: stems,
    importers: (dir, all, files) => {
      const want = new Map(files.map(x => [x[0], x])), out = new Map();
      for (const [file, code] of all) for (const r of requiresOf(file, code)) {
        const x = want.get(r.piece); if (!x) continue;
        const problem = fault(r, r.entry ? x[2] : null), l = out.get(r.piece) || out.set(r.piece, []).get(r.piece), had = l.find(y => y.file === file);
        if (!had) l.push({ file, problem }); else had.problem ||= problem;
      }
      return out;
    },
    extra: (dir, [p, , name], all) => {
      const c = bare(all.get(`${S}${p}/lib/index.ts`) || ''), n = esc(name);
      return new RegExp(`^export\\s*\\{[^}]*(\\bas\\s+${n}\\b|[{,\\s]${n}\\s*[,}])|^export\\s+(declare\\s+)?(const|let|function\\*?|class)\\s+${n}(?![\\w$])`, 'm').test(c) ? '' : `lib/index.ts does not export ${name}`;
    },
    tests: dir => {
      const out = run(dir, 'node', 'tools/test.js'), k = w => +(new RegExp(`^# ${w} +(\\d+)`, 'm').exec(out) || [0, 0])[1];
      return { passing: k('pass'), failing: k('fail'), note: k('pass') ? '' : 'WOULD NOT START: ' + (out.split('\n').find(l => /Error/.test(l)) || '').slice(0, 200), out: out.slice(0, 2500) };
    },
  });
}
