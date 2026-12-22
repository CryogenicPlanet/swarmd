// Prettier restyles whole files, back and forth, while 8 workers edit them.
// node fmt.js <dir with lib/ and node_modules> <label>
const fs = require('fs'), cp = require('child_process'), path = require('path');
const [D, label] = process.argv.slice(2);
const wait = (ms) => new Promise((r) => setTimeout(r, ms));
const files = ['lib/response.js', 'lib/application.js'].map((f) => path.join(D, f));

// One edit is one process: read, think for 150 ms, mark one line of real code, save.
const edit = `
const fs = require('fs'), [f, n, tag] = process.argv.slice(1), L = fs.readFileSync(f, 'utf8').split('\\n');
setTimeout(() => {
  const c = L.map((l, i) => (/^\\s+(return|if|var) .*[;{]?$/.test(l) && !/[(,]$/.test(l) ? i : -1)).filter((i) => i >= 0);
  const i = c[n % c.length]; L[i] += ' // ' + tag;
  const t = f + '.' + process.pid; fs.writeFileSync(t, L.join('\\n')); fs.renameSync(t, f);
}, 150)`;
const run = (c, a) => new Promise((r) => cp.spawn(c, a, { cwd: D, stdio: 'ignore' }).on('exit', r));

(async () => {
  const styles = [['--tab-width=4', '--no-semi', '--print-width=60'], ['--tab-width=2', '--single-quote', '--print-width=100']];
  const tags = [];
  let stop = false, restyles = 0;
  const formatter = (async () => {
    while (!stop) { await run('node_modules/.bin/prettier', ['--write', ...styles[restyles++ % 2], ...files]); await wait(100); }
  })();
  await Promise.all([...Array(8).keys()].map(async (a) => {
    for (let k = 0; k < 12; k++) {
      const t = 'EDIT-' + a + '-' + k + '-';
      tags.push(t);
      await run('node', ['-e', edit, files[(a + k) % 2], String(a * 37 + k * 11), t]);
      await wait(Math.random() * 100);
    }
  }));
  stop = true;
  await formatter;
  await wait(1500);
  const all = files.map((f) => fs.readFileSync(f, 'utf8')).join('\n');
  const valid = files.every((f) => cp.spawnSync('node', ['--check', f]).status === 0);
  console.log(`${label}: edits ${tags.length}, whole-file restyles ${restyles}, LOST ${tags.filter((t) => !all.includes(t)).length}, duplicated ${tags.filter((t) => all.split(t).length > 2).length}, conflict markers ${(all.match(/^<<<<<<< /gm) || []).length}, still valid JavaScript: ${valid ? 'yes' : 'NO'}`);
})();
