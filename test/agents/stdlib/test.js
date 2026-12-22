// Runs the tape tests of the packages, one process per package, as many at once as there are cores.
//   node tools/test.js [package ...]      for example math/base/special/abs; every package by default
const fs = require('fs'), path = require('path'), cp = require('child_process'), os = require('os');
const root = path.join(__dirname, '..'), S = path.join(root, 'packages/@stdlib');
const find = d => fs.readdirSync(path.join(S, d), { withFileTypes: true }).filter(e => e.isDirectory() && !['lib', 'data'].includes(e.name)).flatMap(e => e.name === 'test' ? [d] : find(path.posix.join(d, e.name)));
const wanted = process.argv.slice(2).map(a => a.replace(/^(\.\/)?(packages\/)?(@stdlib\/)?/, '').replace(/\/$/, ''));
const packages = (wanted.length ? wanted : find('.')).sort();
const env = { ...process.env, NODE_PATH: path.join(root, 'packages') };
// The tests draw random inputs. A fixed seed makes every run try the same ones.
const one = `let s = 1; Math.random = () => ((s = s * 48271 % 2147483647) - 1) / 2147483646; for (const f of process.argv.slice(1)) require(f)`;
const run = p => new Promise(done => {
  const t = path.join(S, p, 'test'), tests = fs.existsSync(t) ? fs.readdirSync(t).filter(f => /^test(\..+)?\.(js|ts)$/.test(f)).sort() : [];
  if (!tests.length) return done({ p, pass: 0, fail: 0, out: '' });
  cp.execFile(process.execPath, ['--require', require.resolve('tsx/cjs'), '-e', one, ...tests.map(f => path.join(t, f))], { cwd: root, env, maxBuffer: 1 << 27, timeout: 120000 }, (error, stdout, stderr) => {
    const last = w => { const m = [...stdout.matchAll(new RegExp(`^# ${w} +(\\d+)`, 'gm'))].pop(); return m ? +m[1] : null };
    const pass = last('pass'), fail = last('fail') || 0;
    if (pass === null) return done({ p, pass: 0, fail: 1, out: `did not finish: ${(stderr.split('\n').find(l => /Error/.test(l)) || String(error && error.message)).slice(0, 300)}` });
    done({ p, pass, fail: fail || (error ? 1 : 0), out: stdout.split('\n').filter((l, i, a) => /^not ok/.test(l) || /^not ok/.test(a[i - 1] || '') || /^not ok/.test(a[i - 2] || '')).slice(0, 12).join('\n') });
  });
});
(async () => {
  const results = [], queue = [...packages];
  await Promise.all(Array.from({ length: Math.min(os.availableParallelism(), queue.length) }, async () => { while (queue.length) results.push(await run(queue.shift())) }));
  const bad = results.filter(r => r.fail).sort((a, b) => a.p < b.p ? -1 : 1);
  bad.slice(0, 20).forEach(r => console.log(`FAILED ${r.p}\n${r.out}`));
  console.log(`packages ${results.length}, failing packages ${bad.length}\n# pass ${results.reduce((a, r) => a + r.pass, 0)}\n# fail ${results.reduce((a, r) => a + r.fail, 0)}`);
  process.exitCode = bad.length ? 1 : 0;
})();
