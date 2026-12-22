// The 24-job swarm. node jobs.js prompt <all|a|b>  |  node jobs.js check <dir> [all|a|b]
const fs = require('fs'), path = require('path'), cp = require('child_process');
const L = s => s.split(' ');
const res = L('status links send json jsonp sendStatus sendFile download type format attachment append set get clearCookie cookie location redirect vary render');
const app = L('init defaultConfiguration lazyrouter handle use route engine param set path enabled disabled enable disable all render listen');
const router = L('param handle process_params use route');
const plugins = L('cors gzip csrf jwt etag trace-id rate-limit health metrics session');
const chunk = (a, n) => a.length ? [a.slice(0, n), ...chunk(a.slice(n), n)] : [];
const camel = s => s.replace(/-(.)/g, (_, c) => c.toUpperCase());

const codemod = (file, pre, obj, names) => ({ id: `mod-${pre}-${names[0]}`, kind: 'codemod', file, names, pre,
  text: `For each NAME in (${names.join(', ')}), in order, run this command as its own shell call: npx jscodeshift --silent -t tools/migrate.js --prefix=${obj} --label=${pre} --method=NAME ${file} && npx prettier --write ${file}` });
const owner = (file, obj, names, team) => ({ id: `own-${team}`, kind: 'owner', file, names, team, obj,
  text: `In ${file}, for each NAME in (${names.join(', ')}), in order, add the comment line \`// owner: ${team}/NAME\` directly above the line that starts with \`${obj}.NAME =\`. Make each one a separate edit with your file-editing tool (not a script, not sed), and after each edit run: npx prettier --write ${file}` });
const plugin = (n) => ({ id: `plug-${n}`, kind: 'plugin', n,
  text: `Create lib/plugins/${n}.js containing exactly \`'use strict';\\n\\nmodule.exports = function ${camel(n)}(req, res, next) {\\n  next();\\n};\\n\`. Then with your file-editing tool add the line \`  ${camel(n)}: require('./${n}'),\` to the object in lib/plugins/index.js, and the line \`  * add ${n} plugin\` at the end of the "unreleased" list at the top of History.md. Other agents add their own lines there; keep theirs. Then run: npx prettier --write lib/plugins/index.js` });
const rename = (from, to) => ({ id: `mv-${path.basename(to, '.js')}`, kind: 'rename', from, to,
  text: `Rename ${from} to ${to} with \`git mv\`, then update every require of it in lib/ and test/ so nothing refers to the old name.` });

const jobs = [
  ...chunk(res, 4).map(n => codemod('lib/response.js', 'res', 'res', n)),
  ...chunk(app, 6).map(n => codemod('lib/application.js', 'app', 'app', n)),
  codemod('lib/router/index.js', 'router', 'proto', router),
  owner('lib/response.js', 'res', L('status json format set cookie'), 'red'),
  owner('lib/response.js', 'res', L('send download get vary render'), 'blue'),
  owner('lib/application.js', 'app', L('init use engine set listen'), 'green'),
  ...plugins.map(plugin),
  rename('lib/utils.js', 'lib/helpers.js'), rename('lib/view.js', 'lib/template-view.js'),
];
// Twice the size: a second wave over the same files.
const more = [
  ...chunk(res, 4).map(n => codemod('lib/response.js', 'audit-res', 'res', n)),
  ...chunk(app, 6).map(n => codemod('lib/application.js', 'audit-app', 'app', n)),
  codemod('lib/router/index.js', 'audit-router', 'proto', router),
  owner('lib/response.js', 'res', L('links jsonp sendFile attachment location'), 'gold'),
  owner('lib/response.js', 'res', L('sendStatus append clearCookie redirect'), 'cyan'),
  owner('lib/application.js', 'app', L('handle param path enabled all'), 'pink'),
  ...L('hsts proxy brotli cache-key redact locale tenant quota audit-log ping geoip replay').map(plugin),
];
// Half each for a mixed run: both halves hit the same files.
const pick = w => w === 'mega' ? [...jobs, ...more] : w === 'megaA' || w === 'megaB' ? [...jobs, ...more].filter((_, i) => (i % 2 === 0) === (w === 'megaA')) : jobs.filter((_, i) => w === 'all' || (i % 2 === 0) === (w === 'a'));

const rules = 'Do only this job, in the current directory. Other agents are changing the same files at the same time; leave their changes alone. Do not revert, restore, check out or commit anything. If one of your edits is refused, read the file again and retry it. Do not run tests, and stop when your job is done.';
const prompt = w => `You are the lead of a swarm working on this Express codebase. Do not edit any file yourself. Launch exactly ${pick(w).length} subagents, one per job below, all at once so they run in parallel, all in this same directory (no worktrees, no copies). Do not serialise them, and do not tell them to wait for one another. Many of them change the same files at the same time; that is intended.

Give each subagent its job text word for word, plus: "${rules}"

${pick(w).map((j, i) => `JOB ${i + 1}: ${j.text}`).join('\n\n')}

When all have finished, reply DONE. Do not check, fix or test their work.`;

const check = (dir, w) => {
  const rd = f => { try { return fs.readFileSync(path.join(dir, f), 'utf8') } catch { return '' } };
  const count = (s, x) => s.split(x).length - 1;
  const bad = [], per = {}; let want = 0;
  const need = (j, ok, why) => { want++; per[j.kind] ??= [0, 0]; per[j.kind][1]++; ok ? per[j.kind][0]++ : bad.push(`${j.id}: ${why}`) };
  for (const j of pick(w)) {
    if (j.kind === 'codemod') j.names.forEach(n => { const c = count(rd(j.file), `trace('${j.pre}.${n}')`); need(j, c === 1, `${n} migrated x${c}`) });
    if (j.kind === 'owner') j.names.forEach(n => {
      const t = `// owner: ${j.team}/${n}\n`, s = rd(j.file), c = count(s, t);
      need(j, c === 1 && s.split(t)[1].startsWith(`${j.obj}.${n} =`), `comment for ${n} x${c}${c === 1 ? ' in the wrong place' : ''}`) });
    if (j.kind === 'plugin') {
      need(j, rd(`lib/plugins/${j.n}.js`).includes(`function ${camel(j.n)}`), 'no module');
      const a = count(rd('lib/plugins/index.js'), `require('./${j.n}')`), b = count(rd('History.md'), `add ${j.n} plugin`);
      need(j, a === 1, `registered x${a}`); need(j, b === 1, `in History.md x${b}`);
    }
    if (j.kind === 'rename') {
      need(j, !fs.existsSync(path.join(dir, j.from)) && rd(j.to), `${j.from} not moved`);
      const o = path.basename(j.from, '.js');
      const left = cp.execSync(`grep -rnE "require\\(['\\"](\\./|\\.\\./|\\.\\./lib/)${o}(\\.js)?['\\"]\\)" lib test | grep -vE "test/(support/utils|.*/support)|support/utils" || true`, { cwd: dir }).toString().trim().split('\n').filter(l => l && !(o === 'utils' && /test\/.*require\('\.\/(support\/)?utils'\)/.test(l) && fs.existsSync(path.join(dir, 'test/support/utils.js')) && /support/.test(l)));
      need(j, !left.length, 'old requires left: ' + left.join(' | ').slice(0, 200));
    }
  }
  const marks = cp.execSync('grep -rcE "^<<<<<<< " lib test History.md | grep -v ":0" || true', { cwd: dir }).toString().trim().replace(/\n/g, ' ');
  const t = cp.spawnSync('node_modules/.bin/mocha', ['--require', 'test/support/env', '--reporter', 'dot', '--check-leaks', 'test/', 'test/acceptance/'], { cwd: dir, encoding: 'utf8', timeout: 60000 });
  const n = (re) => +(re.exec(t.stdout) || [0, 0])[1];
  console.log(`   pieces of work kept ${want - bad.length}/${want}  ${Object.entries(per).map(([k, [a, b]]) => `${k} ${a}/${b}`).join('  ')}`);
  console.log(`   conflict markers: ${marks || 'none'}   tests ${n(/(\d+) passing/)}/1288 failing ${n(/(\d+) failing/)}${(t.stdout||'').includes('passing') ? '' : '  WOULD NOT START: ' + ((t.stderr||'').split('\n').find(l => /Error/.test(l)) || '')}`);
  bad.slice(0, 40).forEach(b => console.log('   MISSING ' + b));
};
const [cmd, a, b] = process.argv.slice(2);
if (cmd === 'prompt') console.log(prompt(a || 'all'));
if (cmd === 'one') console.log(`${pick(a)[+b].text}\n\n${rules}`);
if (cmd === 'check') check(a, b || 'all');
if (cmd === 'jobs') console.log(JSON.stringify(pick(a || 'all')));
