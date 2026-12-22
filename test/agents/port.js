// A long refactor: mathjs from JavaScript to strict TypeScript. SIZE=small|mid|all
//   node port.js whole [dir] | one <n> [dir]    the prompt for one agent alone, or for agent n of 24
//   FREE=1 with whole: says nothing about other agents, subagents or git
//   node port.js left <dir>                     files that still need work (agents go again until there are none)
//   node port.js check <dir>
const fs = require('fs'), path = require('path'), cp = require('child_process');
const AGENTS = +process.env.N || 24, [cmd, a, b] = process.argv.slice(2);
const read = (d, f) => { try { return fs.readFileSync(path.join(d, f), 'utf8') } catch { return '' } };
const list = d => JSON.parse(read(d, 'files.json'));
const run = (dir, c, ...x) => { const r = cp.spawnSync(c, x, { cwd: dir, encoding: 'utf8', timeout: 300000, maxBuffer: 1 << 28, env: { ...process.env, PATH: `${dir}/node_modules/.bin:${process.env.PATH}` } }); return (r.stdout || '') + (r.stderr || '') };
const state = dir => {
  const out = run(dir, 'tsc', '-p', 'tsconfig.port.json', '--pretty', 'false'), errors = {}, table = read(dir, 'MIGRATION.md');
  for (const m of out.matchAll(/^(\S+?)\.(ts|js)\(\d+,\d+\): error (.*)/gm)) (errors[m[1]] ||= []).push(m[3]);
  const files = list(dir).map(([f, n]) => {
    const code = read(dir, f + '.ts'), plain = code.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/(?!.*@ts-).*$/gm, '');
    const cheats = (plain.replace(/'[^'\n]*'|"[^"\n]*"/g, "''").match(/[:<|,(]\s*any\b(?!\s*:)|\bas any\b|\bany\[\]|@ts-(ignore|expect-error|nocheck)|as unknown as/g) || []).length;
    const why = !fs.existsSync(path.join(dir, f + '.ts')) ? 'not converted' : read(dir, f + '.js') ? 'the .js file is still there' : /^(<<<<<<<|>>>>>>>)/m.test(code) ? 'has conflict markers' : errors[f] ? `${errors[f].length} type errors` : cheats ? `${cheats} times any, ignore or a forced cast` : '';
    return { f, n, why, listed: new RegExp(`^\\|\\s*${f.replace(/[.]/g, '\\.')}\\s*\\|\\s*done\\b`, 'mi').test(table) };
  });
  return { files, other: Object.keys(errors).filter(f => !files.some(x => x.f === f)) };
};
const left = dir => { const s = state(dir); return [...s.files.filter(x => x.why || !x.listed).map(x => [x.f, x.why ? x.n : 5, x.why || 'its row in MIGRATION.md does not say done']), ...s.other.map(f => [f, 20, 'type errors'])] };
const lines = l => l.map(([f, , why]) => `- ${f}${why && why !== 'not converted' ? ` (${why})` : ''}`).join('\n');
const text = (l, alone) => `Read AGENTS.md. Convert these files the way it says:\n${lines(l)}\n${process.env.FREE ? 'Keep going until every file on the list is done and the result is in this folder. Then reply with one short line.' : `${alone ? 'You are the only one working on this. Do not launch other agents.' : 'Other agents convert the other files at the same time, in this same project. Leave those files alone and ignore errors in them. Run only the tests of your own files. Do not launch other agents.'} Do not commit, revert, restore, check out or stash anything. Keep going until every file on the list is done. Then reply with one short line.`}`;
const todo = d => JSON.parse(read(d, '../todo.json') || 'null') || list(d).map(([f, n]) => [f, n]);
const groups = l => { // biggest file first, always to the agent with the least to do
  const g = Array.from({ length: AGENTS }, () => ({ n: 0, l: [] }));
  [...l].sort((x, y) => y[1] - x[1] || (x[0] < y[0] ? -1 : 1)).forEach(x => { const t = g.reduce((p, q) => q.n < p.n ? q : p); t.n += x[1] + 15; t.l.push(x) });
  return g.map(x => x.l).filter(x => x.length) };
const check = dir => {
  const s = state(dir), out = run(dir, 'npx', 'mocha', 'test/unit-tests'), k = w => +(new RegExp(`(\\d+) ${w}`).exec(out) || [0, 0])[1];
  const marked = run(dir, 'grep', '-rlE', '^(<<<<<<<|>>>>>>>)', 'src', 'MIGRATION.md').trim().split('\n').filter(Boolean), bad = s.files.filter(x => x.why);
  console.log(`   pieces of work kept ${s.files.length - bad.length}/${s.files.length}  rows in the table ${s.files.filter(x => x.listed).length}/${s.files.length}  other files with errors ${s.other.length}`);
  console.log(`   conflict markers: ${marked.join(' ') || 'none'}   tests ${k('passing')}/6723 failing ${k('failing')}${k('passing') ? '' : '  WOULD NOT START: ' + (out.split('\n').find(l => /Error/.test(l)) || '').slice(0, 200)}`);
  bad.slice(0, 40).forEach(x => console.log(`   MISSING ${x.f}: ${x.why}`)); if (k('failing')) console.log(out.slice(out.indexOf('failing')).slice(0, 2500));
};
if (cmd === 'whole') console.log(text(todo(a), true));
if (cmd === 'one') { const g = groups(todo(b))[a]; if (g) console.log(text(g, false)) }
if (cmd === 'left') console.log(JSON.stringify(left(path.resolve(a))));
if (cmd === 'check') check(path.resolve(a));
