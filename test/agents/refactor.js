// A real refactor: validator.js (113 files, 6,158 lines) from JavaScript to strict TypeScript.
//   node refactor.js whole | one <n> | jobs | check <dir>     as in shop.js
// The groundwork (refactor/, prepare-refactor.sh) lets .js and .ts files build side by side.
const fs = require('fs'), path = require('path'), cp = require('child_process');
const BASE = path.join(__dirname, '../../proj/refactor'), AGENTS = 24;
const list = JSON.parse(fs.readFileSync(path.join(BASE, 'files.json'), 'utf8')); // [path without .js, lines]
// Biggest file first, always to the agent with the least to do.
const groups = Array.from({ length: AGENTS }, () => ({ lines: 0, files: [] }));
[...list].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1)).forEach(([f, n]) => {
  const g = groups.reduce((a, b) => b.lines < a.lines ? b : a); g.lines += n + 15; g.files.push(f) });
const how = `Rename each file from .js to .ts with \`git mv\` and give it real types:
- Type every parameter and every exported function. Give options objects an exported interface.
- Do not use \`any\`, \`@ts-ignore\`, \`@ts-expect-error\`, \`@ts-nocheck\` or \`as unknown as\`.
- Do not change what the code does, the names it exports, or anything outside src/. Imports stay without a file extension.
- \`npm run typecheck\` (tsc in strict mode) must report no errors in these files. .js files that are left are not checked.`;
const whole = () => `This is validator.js. Convert all of src/, ${list.length} files, from JavaScript to strict TypeScript.\n${how}\nDo all of it yourself, without launching other agents. Do not commit anything. Work until every file is converted, \`npm run typecheck\` reports no errors at all and \`npm test\` passes. Then reply with one short line.`;
const one = g => `This is validator.js. Its src/ is being converted from JavaScript to strict TypeScript. Convert these files:\n${g.files.map(f => `- ${f}.js`).join('\n')}\n${how}\nOther agents are converting the other files at the same time: leave those alone, and ignore errors in them. If a function you call has no useful types yet, type your side by what it does. Do not run \`npm test\` or the build, and do not revert, restore, check out or commit anything. Reply with one short line when done.`;
const jobs = () => ({ agents: AGENTS, files: [], marks: [] });
const check = dir => {
  const has = f => fs.existsSync(path.join(dir, f)), run = (c, ...a) => { const r = cp.spawnSync(c, a, { cwd: dir, encoding: 'utf8', timeout: 180000, env: { ...process.env, PATH: `${dir}/node_modules/.bin:${process.env.PATH}` } }); return (r.stdout || '') + (r.stderr || '') };
  const errors = [...run('tsc').matchAll(/^(src\/[^(]+)\.ts\(\d+,\d+\): error .*/gm)], bad = [];
  let cheats = 0;
  for (const [f] of list) {
    const n = errors.filter(m => m[1] === f).length;
    if (!has(`${f}.ts`) || has(`${f}.js`)) { bad.push(`${f}: ${has(`${f}.ts`) ? 'the .js file is still there' : 'not converted'}`); continue }
    const code = fs.readFileSync(path.join(dir, `${f}.ts`), 'utf8'), c = (code.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/(?!.*@ts-).*$/gm, '').match(/[:<|,(]\s*any\b(?!\w)|\bas any\b|\bany\[\]|@ts-(ignore|expect-error|nocheck)|as unknown as/g) || []).length;
    cheats += c; if (n || c) bad.push(`${f}: ${n} type errors, ${c} any or ignore`);
  }
  const out = run('npm', 'test'), k = w => +(new RegExp(`(\\d+) ${w}`).exec(out) || [0, 0])[1], marked = run('grep', '-rlE', '^(<<<<<<<|>>>>>>>)', 'src').trim().split('\n').filter(Boolean);
  console.log(`   pieces of work kept ${list.length - bad.length}/${list.length}  works ${k('passing') === 323 ? 24 : 0}/24  type errors ${errors.length}  cheats ${cheats}`);
  console.log(`   conflict markers: ${marked.join(' ') || 'none'}   tests ${k('passing')}/323 failing ${k('failing')}${k('passing') ? '' : '  WOULD NOT START: ' + (out.split('\n').find(l => /Error/.test(l)) || '').slice(0, 200)}`);
  bad.forEach(b => console.log('   MISSING ' + b)); if (k('failing')) console.log(out.slice(out.indexOf('failing')).slice(0, 1500));
};
const [cmd, a] = process.argv.slice(2);
if (cmd === 'whole') console.log(whole());
if (cmd === 'one') console.log(one(groups[a]));
if (cmd === 'jobs') console.log(JSON.stringify(jobs()));
if (cmd === 'groups') console.log(groups.map(g => `${g.files.length} files, ${g.lines} lines`).join('\n'));
if (cmd === 'check') check(path.resolve(a));
