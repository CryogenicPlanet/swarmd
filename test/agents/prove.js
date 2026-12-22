// Proof that the judge of engine.js or stdlib.js accepts a correct conversion and names what is
// undone. Converts a few pieces of a prepared project by script, checks, then spoils one thing at a
// time and checks again.    node prove.js <engine|stdlib> <prepared project> <new folder to work in>
const fs = require('fs'), path = require('path'), cp = require('child_process');
const [kind, from, work] = process.argv.slice(2);
const proof = require(`./${kind}/proof.js`), judge = path.join(__dirname, `${kind}.js`);
const sh = (c, dir) => cp.execSync(c, { cwd: dir, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });
const good = path.join(path.resolve(work), 'good');
fs.mkdirSync(work); sh(`cp -a --reflink=auto '${path.resolve(from)}' '${good}'`, work);
proof.convert(good);
const done = f => text => { const t = fs.readFileSync(f, 'utf8'), u = text(t); if (u === t) throw new Error(`nothing to change in ${f}`); fs.writeFileSync(f, u) };
const report = dir => sh(`node '${judge}' check '${dir}'`, dir).split('\n').filter(l => /pieces of work|type errors|conflict markers|not converted|STALE|NO ROW|MISSING|✖|^\s+\d+\) /.test(l)).slice(0, 16).join('\n');
let wrong = 0;
const expect = (text, yes, no) => { for (const r of yes) if (!r.test(text)) { wrong++; console.log(`   PROOF FAILED: the judge should say ${r}`) } for (const r of no) if (r.test(text)) { wrong++; console.log(`   PROOF FAILED: the judge should not say ${r}`) } };
const first = report(good), n = proof.pieces.length;
console.log(`== correct conversion of ${proof.pieces.join(', ')}\n${first}`);
expect(first, [new RegExp(`pieces of work kept ${n}/`), new RegExp(`importers updated ${n}/${n} .*\\(0 stale`), /type errors 0 /, /conflict markers: none/, /tests (\d+)\/\1 failing 0/], [/MISSING|STALE|NO ROW/]);
// Agents may commit their work or leave it: the judge reads the files, so it says the same either way.
const committed = path.join(path.resolve(work), 'committed'); sh(`cp -a --reflink=auto '${good}' '${committed}'`, work);
sh('git add -A && git -c user.name=lab -c user.email=lab@localhost commit -qm done', committed);
const second = report(committed); console.log(`== the same, committed: ${second === first ? 'the judge says the same' : second}`);
if (second !== first) { wrong++; console.log('   PROOF FAILED: a committed result is judged differently') }
proof.spoil.forEach(([what, says, how], i) => {
  const dir = path.join(path.resolve(work), `spoiled-${i}`); sh(`cp -a --reflink=auto '${good}' '${dir}'`, work);
  how(dir, f => done(path.join(dir, f)));
  const text = report(dir);
  console.log(`== ${what}\n${text}`); expect(text, [says], []); fs.rmSync(dir, { recursive: true, force: true });
});
console.log(wrong ? `${wrong} checks of the proof failed` : 'the judge said what it should every time'); process.exitCode = wrong ? 1 : 0;
