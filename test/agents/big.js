// What engine.js and stdlib.js share: a long refactor in which converting a module also means
// changing the files that import it. One lead agent gets the whole job and splits it as it likes.
//   node <job>.js whole <dir>     the prompt, the same for every way; in a second round it lists what is not
//                                 finished. It says nothing about agents or git, so FREE changes nothing.
//   node <job>.js left <dir>      pieces (files or packages) that still need work
//   node <job>.js check <dir>     the judge
//   node <job>.js overlap <dir>   how many files must change for more than one module's sake
// files.json of a project: [piece, lines, name to export or "", number of importing files].
const fs = require('fs'), path = require('path'), cp = require('child_process');
const read = (d, f) => { try { return fs.readFileSync(path.join(d, f), 'utf8') } catch { return '' } };
const json = (d, f) => JSON.parse(read(d, f) || 'null');
const run = (dir, c, ...x) => { const r = cp.spawnSync(c, x, { cwd: dir, encoding: 'utf8', timeout: 900000, maxBuffer: 1 << 28, env: { ...process.env, PATH: `${dir}/node_modules/.bin:${process.env.PATH}` } }); return (r.stdout || '') + (r.stderr || '') };
const walk = (dir, top) => { let out = []; let es; try { es = fs.readdirSync(path.join(dir, top), { withFileTypes: true }) } catch { return out }
  for (const e of es) { const p = `${top}/${e.name}`; if (e.isDirectory()) { if (e.name !== 'node_modules') out = out.concat(walk(dir, p)) } else out.push(p) } return out };
// Comments out, strings kept.
const TOKEN = /('(?:\\.|[^'\\\n])*'|"(?:\\.|[^"\\\n])*"|`(?:\\.|[^`\\])*`|(?<=[=(,:;!&|?{[]\s*)\/(?![*\/])(?:\\.|\[(?:\\.|[^\]\\\n])*\]|[^\/\\\n[])+\/)|\/\*[\s\S]*?\*\/|\/\/[^\n]*/g;
const bare = code => code.replace(TOKEN, (m, keep) => keep || ' ');
const MARKS = /^(<<<<<<<|>>>>>>>)/m;
const cheats = code => (bare(code).replace(/'(?:\\.|[^'\\\n])*'|"(?:\\.|[^"\\\n])*"|`(?:\\.|[^`\\])*`/g, "''").match(/[:<|,(]\s*any\b(?!\s*[:(])|\bas any\b|\bany\[\]|as unknown as/g) || []).length
  + (code.match(/\/[\/*]\s*@ts-(ignore|expect-error|nocheck)/g) || []).length;
const esc = s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

// job: { roots of code; old: what a converted file may no longer hold; pieceFiles(dir, piece) its files without extension;
//        importers(dir, sources, pieces) -> Map piece -> [{ file, problem }]; extra(dir, piece) -> problem or '';
//        line(piece) for the prompt; rules; tests(dir) -> { passing, failing, note, out } }
const make = job => {
  const list = d => json(d, 'files.json');
  const state = dir => {
    const files = list(dir), errors = {}, table = read(dir, 'MIGRATION.md'), all = new Map();
    for (const top of job.roots) for (const f of walk(dir, top)) if (/\.(m?js|ts)$/.test(f)) all.set(f, read(dir, f));
    const out = run(dir, 'tsc', '-p', 'tsconfig.port.json', '--pretty', 'false');
    for (const m of out.matchAll(/^(\S+?)\(\d+,\d+\): error (.*)/gm)) (errors[m[1]] ||= []).push(m[2]);
    for (const m of out.matchAll(/^error (.*)/gm)) (errors['tsconfig.port.json'] ||= []).push(m[1]);
    const imports = job.importers(dir, all, files), owned = new Set();
    const rows = files.map(x => {
      const [f, n] = x, stems = job.pieceFiles(dir, f); let why = '', bad = 0, forced = 0, marks = false, left = [], both = [], old = 0;
      for (const s of stems) {
        const ts = all.get(s + '.ts'), js = all.get(s + '.js'); owned.add(s + '.ts').add(s + '.js');
        if (ts === undefined) { left.push(s); if (js !== undefined && MARKS.test(js)) marks = true; continue }
        if (js !== undefined) both.push(s);
        if (MARKS.test(ts)) marks = true;
        bad += (errors[s + '.ts'] || []).length; forced += cheats(ts);
        if (job.old.test(bare(ts))) old++;
      }
      why = left.length === stems.length ? 'not converted' : left.length ? `${left.length} of its files not converted: ${left[0]}.js` : both.length ? `the .js file is still there: ${both[0]}.js` : marks ? 'has conflict markers' : old ? 'still has a default export or module.exports' : bad ? `${bad} type errors` : forced ? `${forced} times any, ignore or a forced cast` : job.extra(dir, x, all);
      const imp = imports.get(f) || [], stale = left.length === stems.length ? [] : imp.filter(i => i.problem);
      return { f, n, why, stale, importers: imp.length, listed: new RegExp(`^\\|\\s*${esc(f)}\\s*\\|\\s*done\\b`, 'mi').test(table) };
    });
    const other = Object.keys(errors).filter(f => !owned.has(f));
    const marked = [...all].filter(([, c]) => MARKS.test(c)).map(([f]) => f).concat(MARKS.test(table) ? ['MIGRATION.md'] : []);
    return { rows, other, marked, errors: Object.values(errors).reduce((a, e) => a + e.length, 0) };
  };
  const stale = x => `${x.stale.length} importers not updated: ${x.stale.slice(0, 5).map(i => `${i.file} (${i.problem})`).join(', ')}`;
  const todoWhy = x => [x.why, x.stale.length ? stale(x) : '', x.listed ? '' : 'its row in MIGRATION.md does not say done'].filter(Boolean);
  const left = dir => { const s = state(dir); return [...s.rows.filter(x => todoWhy(x).length).map(x => [x.f, x.why ? x.n : 5 + x.stale.length * 3, todoWhy(x).join('; ')]), ...s.other.map(f => [f, 20, 'type errors'])] };

  const whole = dir => {
    const todo = json(dir, '../todo.json'), base = json(dir, 'base.json');
    return `Move this project to strict TypeScript, the way AGENTS.md says. Read it first. The job is every ${job.piece} that has a row in MIGRATION.md (${list(dir).length} of them). That table is also the shared registry: each ${job.piece} records there that it is done.

${job.change}

Check your work with npm run typecheck (no errors) and npm test (the untouched project passes ${base.passing} ${job.counted}, and none may fail). Keep going until every row says done, every importer is up to date, both checks are clean and the result is in this folder. Then reply with one short line.` +
      (todo ? `\n\nAn earlier round stopped before the end. Not finished yet:\n${todo.map(([f, , why]) => `- ${f} (${why})`).join('\n')}` : '');
  };

  const check = dir => {
    const s = state(dir), t = job.tests(dir), base = json(dir, 'base.json'), n = s.rows.length;
    // A row that says done on an unconverted module is work someone saved over.
    for (const x of s.rows) if (x.why === 'not converted' && x.listed) x.why = 'not converted, though its row in MIGRATION.md says done';
    const bad = s.rows.filter(x => x.why), begun = bad.filter(x => x.why !== 'not converted'), old = s.rows.filter(x => x.stale.length), unlisted = s.rows.filter(x => !x.listed);
    const converted = s.rows.filter(x => x.why !== 'not converted');
    console.log(`   pieces of work kept ${n - bad.length}/${n}  importers updated ${converted.filter(x => !x.stale.length).length}/${converted.length} converted pieces (${old.reduce((a, x) => a + x.stale.length, 0)} stale imports)  rows in the table ${n - unlisted.length}/${n}`);
    console.log(`   type errors ${s.errors}  other files with errors ${s.other.length}${s.other.length ? ': ' + s.other.slice(0, 8).join(' ') : ''}`);
    console.log(`   conflict markers: ${s.marked.join(' ') || 'none'}   tests ${t.passing}/${base.passing} failing ${t.failing}${t.note ? '  ' + t.note : ''}`);
    if (bad.length > begun.length) console.log(`   not converted at all: ${bad.length - begun.length}`);
    begun.slice(0, 40).forEach(x => console.log(`   MISSING ${x.f}: ${x.why}`));
    old.slice(0, 40).forEach(x => console.log(`   STALE ${x.f}: ${stale(x)}`));
    unlisted.filter(x => !x.why).slice(0, 40).forEach(x => console.log(`   NO ROW ${x.f}: converted, but its row in MIGRATION.md does not say done`));
    if (t.failing || t.passing !== base.passing) console.log(t.out.slice(-3000));
  };

  // A file changes for a module's sake when it is part of that module or imports it.
  const overlap = dir => {
    const all = new Map(); for (const top of job.roots) for (const f of walk(dir, top)) if (/\.(m?js|ts)$/.test(f)) all.set(f, read(dir, f));
    const files = list(dir), imports = job.importers(dir, all, files), why = new Map();
    const change = (f, p) => (why.get(f) || why.set(f, new Set()).get(f)).add(p);
    let own = 0, lines = 0;
    for (const [p, n] of files) { lines += n; for (const s of job.pieceFiles(dir, p)) { own++; change(all.has(s + '.ts') ? s + '.ts' : s + '.js', p) } for (const i of imports.get(p) || []) change(i.file, p) }
    const c = [...why.values()].map(x => x.size), k = m => c.filter(x => x >= m).length, pc = m => `${k(m)} (${(100 * k(m) / c.length).toFixed(0)}%)`;
    console.log(`   modules ${files.length}  their source files ${own}  lines ${lines}`);
    console.log(`   files that must change ${c.length}, and MIGRATION.md for every module`);
    console.log(`   changed for 2 or more modules' sake ${pc(2)}, 5 or more ${pc(5)}, 20 or more ${pc(20)}`);
    console.log('   most shared: ' + [...why].sort((x, y) => y[1].size - x[1].size).slice(0, 8).map(([f, s]) => `${f} ${s.size}`).join(', '));
  };

  const [cmd, a] = process.argv.slice(2);
  if (cmd === 'whole') console.log(whole(path.resolve(a)));
  if (cmd === 'one') { console.error('this job has no fixed split: run it with solo or one of the lead ways'); process.exitCode = 1 }
  if (cmd === 'left') console.log(JSON.stringify(left(path.resolve(a))));
  if (cmd === 'check') check(path.resolve(a));
  if (cmd === 'overlap') overlap(path.resolve(a));
};
module.exports = { make, read, json, run, walk, bare, esc };
