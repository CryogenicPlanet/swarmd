// Ordinary tools rewrite every file of a project at once, no agents needed. The same edits made
// one after another say what must come out: the final code has to be the same program.
//   node tools.js <dir with lib/ and node_modules> <label> [edits per worker]
// 4 formatters in different styles and `eslint --fix` go over all files again and again. Meanwhile
// 12 workers insert statements (a script, a script that saves by rename, sed -i, >>), and three
// renames of a name go through the whole tree.
const fs = require('fs'), cp = require('child_process'), path = require('path');
const [D, label, per = '12'] = process.argv.slice(2), A = 12, K = +per;
const acorn = require(path.resolve(D, 'node_modules/acorn'));
const files = fs.readdirSync(path.join(D, 'lib'), { recursive: true }).filter(f => f.endsWith('.js')).sort().map(f => 'lib/' + f);
const run = (dir, c, ...a) => new Promise(r => cp.spawn(c, a, { cwd: dir, stdio: 'ignore' }).on('exit', r));
const wait = ms => new Promise(r => setTimeout(r, ms));
const rnd = (s => () => (s = Math.imul(s ^ s >>> 15, 2246822519) + 0x9e3779b9 | 0, (s >>> 0) / 2 ** 32))(+process.env.SEED || 7);

// Insert a statement as the first of the nth function body.
const insert = `const fs=require('fs'),[f,n,tag,how]=process.argv.slice(1);let s=fs.readFileSync(f,'utf8');
setTimeout(()=>{const at=[...s.matchAll(/^.*\\bfunction\\b[^{}]*\\{[ \\t]*\\n/gm)],m=at[n%at.length];
if(!m)process.exit(3);const i=m.index+m[0].length;s=s.slice(0,i)+"void '"+tag+"';\\n"+s.slice(i);
if(how==='rename'){const t=f+'.'+process.pid;fs.writeFileSync(t,s);fs.renameSync(t,f)}else fs.writeFileSync(f,s)},120)`;
const edits = [...Array(A * K).keys()].map(i => {
  const f = files[Math.floor(rnd() ** 2 * files.length)], tag = `EDIT-${i}-`, how = ['script', 'rename', 'append', 'sed'][i % 4];
  const n = fs.readFileSync(path.join(D, f), 'utf8').match(/^.*\bfunction\b[^{}]*\{[ \t]*\n/gm) ? how : 'append';
  return { f, tag, how: n, n: Math.floor(rnd() * 1000) };
});
const make = (dir, e) => e.how === 'append' ? run(dir, 'sh', '-c', `printf "void '%s';\\n" "$1" >>"$2"`, '-', e.tag, e.f)
  : e.how === 'sed' ? run(dir, 'sed', '-i', `$ a void '${e.tag}';`, e.f) : run(dir, 'node', '-e', insert, e.f, String(e.n), e.tag, e.how);
const names = [['debug', 'trace9'], ['mixin', 'blend9'], ['deprecate', 'warn9']];
const rename = (dir, [a, b]) => Promise.all(files.map(f => run(dir, 'sed', '-i', '-E', `s/([^.'"/A-Za-z-])${a}([^'"A-Za-z-])/\\1${b}\\2/g`, f)));

// The program without its layout. Statements that landed in one spot may be in any order.
const shape = (dir, f) => {
  const tags = [], tidy = x => {
    if (Array.isArray(x)) {
      const out = x.filter(s => s?.type !== 'EmptyStatement').map(tidy), mark = s => typeof s === 'string' && s.startsWith('EDIT');
      for (let i = 0; i < out.length; i++) if (mark(out[i])) { let j = i; while (mark(out[j])) j++; out.splice(i, j - i, ...out.slice(i, j).sort()); i = j }
      return out;
    }
    if (!x || typeof x !== 'object') return x;
    if (x instanceof RegExp) return String(x);
    if (x.type === 'ExpressionStatement' && x.expression.operator === 'void' && /^EDIT-/.test(x.expression.argument.value)) { tags.push(x.expression.argument.value); return x.expression.argument.value }
    return Object.fromEntries(Object.entries(x).filter(([k]) => !['start', 'end', 'raw', 'directive'].includes(k)).map(([k, v]) => [k, tidy(v)]));
  };
  try { return { tags, tree: JSON.stringify(tidy(acorn.parse(fs.readFileSync(path.join(dir, f), 'utf8'), { ecmaVersion: 'latest', allowReturnOutsideFunction: true, allowHashBang: true }))) } } catch (e) { return { tags, bad: e.message } }
};

(async () => {
  const want = D + '.want'; fs.rmSync(want, { recursive: true, force: true }); fs.mkdirSync(want); fs.cpSync(path.join(D, 'lib'), path.join(want, 'lib'), { recursive: true });
  // Function n is counted before anything is inserted, and inserting adds no function.
  for (const e of edits) await make(want, e);
  for (const n of names) await rename(want, n);
  const styles = [['--tab-width=4', '--no-semi'], ['--single-quote', '--print-width=100'], ['--print-width=60', '--trailing-comma=none'], ['--use-tabs', '--arrow-parens=avoid']];
  let stop = false, rounds = 0; const t0 = Date.now();
  const loops = [...styles.map(s => ['prettier', '--write', '--log-level=silent', ...s, ...files]), ['eslint', '--fix', ...files]].map(async ([c, ...a]) => { while (!stop) { await run(D, 'node_modules/.bin/' + c, ...a); rounds++ } });
  await Promise.all([...names.map(async (n, i) => { await wait(1500 + i * 2500); await rename(D, n) }),
    ...[...Array(A).keys()].map(async a => { for (let k = 0; k < K; k++) { await make(D, edits[a * K + k]); await wait(rnd() * 400) } })]);
  stop = true; await Promise.all(loops); await wait(2000);
  const now = files.map(f => shape(D, f)), ok = files.map(f => shape(want, f)), tags = now.flatMap(x => x.tags), text = files.map(f => fs.readFileSync(path.join(D, f), 'utf8'));
  if (ok.some(x => x.bad)) throw Error('the serial version is broken: ' + ok.find(x => x.bad).bad);
  const count = t => text.reduce((n, s) => n + s.split(t).length - 1, 0), off = files.filter((f, i) => now[i].tree !== ok[i].tree);
  console.log(`${label}: ${((Date.now() - t0) / 1000).toFixed(0)} s, ${files.length} files, ${rounds} whole-tree passes, edits ${edits.length} LOST ${edits.filter(e => !count(e.tag)).length} doubled ${edits.filter(e => count(e.tag) > 1).length}, files with conflicts ${text.filter(s => /^<<<<<<< /m.test(s)).length}, files that differ from doing it one by one ${off.length}${off.length ? ' (' + off.map(f => f + (now[files.indexOf(f)].bad ? ' does not parse' : '')).join(', ') + ')' : ''}`);
})();
