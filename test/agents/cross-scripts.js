// The ten changes of cross.js made by ten programs at once, without a model: a quick look at the same clash.
//   node cross-scripts.js all <dir> [ms] [order]   ms: from reading a file to saving it. order: same, or shuffled (unless given)
//   node cross-scripts.js <n> <dir> <ms> <order>   one of them
const fs = require('fs'), path = require('path'), cp = require('child_process');
const [n, dir, ms = '20', order = 'shuffled'] = process.argv.slice(2), D = path.resolve(dir);
if (n === 'all') { const t = Date.now(); let left = 10; for (let i = 0; i < 10; i++) cp.spawn(process.execPath, [__filename, String(i), D, ms, order], { stdio: 'inherit' }).on('exit', c => { if (c) console.log(`program ${i} failed`); if (!--left) console.log(`ten programs done in ${((Date.now() - t) / 1000).toFixed(1)} s`) }); return }
process.chdir(D);
const walk = d => fs.readdirSync(d, { withFileTypes: true }).flatMap(e => e.isDirectory() ? walk(path.join(d, e.name)) : e.name.endsWith('.js') ? [path.join(d, e.name)] : []);
const HELPERS = { deepMap: 'mapDeep', containsCollections: 'hasCollections', arraySize: 'sizeOfArray', improveErrorMessage: 'clarifyError' };
const to = (s, x, y) => s.replace(new RegExp(`^const ${x} = `, 'm'), `const ${y} = `).replace(new RegExp(`^(\\s*|.*factory\\((?:\\w+, )?|.*typed\\()${x}(?=,)`, 'gm'), `$1${y}`);
const rel = (f, t) => { const r = path.relative(path.dirname(f), t); return r.startsWith('.') ? r : './' + r };
const DO = [
  s => '// Part of math.js. Licensed under Apache-2.0.\n' + s,
  (s, f) => f.startsWith('src/utils/') ? s : s.replace(/^((?:import|export)[^'"]*?from ')(\.{1,2}\/[^']+)'/gm, (m, a, p) => { const t = path.join(path.dirname(f), p); return t.startsWith('src/utils/') ? `${a}#utils/${t.slice(10)}'` : m }),
  s => to(s, 'name', 'functionName'),
  s => to(s, 'dependencies', 'requires'),
  s => s.replace(/@return\b/g, '@returns'),
  s => s.replace(/^( *\*) See also:\n(?: *\*\s*\n)*((?: *\* +[^@\s].*\n)+)/gm, (m, a, l) => `${a} @see ${l.split('\n').map(x => x.replace(/^ *\* +/, '').trim()).filter(Boolean).join(' ')}\n`),
  (s, f) => /throw new Error\(/.test(s) ? s.replace(/throw new Error\(/g, 'throw new MathError(').replace(/^(?=import |export |const |\/\*)/m, `import { MathError } from '${rel(f, 'src/error/MathError.js')}'\n`) : s,
  (s, f) => f.startsWith('src/function/') && /^export const create/m.test(s) ? s.trimEnd() + `\n\nexport const category = '${f.split('/')[2]}'\n` : s,
  (s, f) => !f.startsWith('src/function/') ? s : s.replace(/\/\*\*(?:(?!\*\/)[\s\S])*?\* Syntax:(?:(?!\*\/)[\s\S])*?\*\//g, c => { const l = c.split('\n'), i = l.findIndex(x => /^\s*\* @param/.test(x)), at = i < 0 ? l.length - 1 : i; l.splice(at, 0, l[at].match(/^\s*/)[0] + '* @complexity O(n), n is the number of elements'); return l.join('\n') }),
  s => s.replace(new RegExp(`\\b(${Object.keys(HELPERS).join('|')})\\b`, 'g'), m => HELPERS[m]),
];
const nap = () => +ms && Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, +ms);
const save = (f, s) => { for (let i = 0; ; i++) try { return fs.writeFileSync(f, s) } catch (e) { if (i > 5) throw e } };
if (n === '1') save('package.json', fs.readFileSync('package.json', 'utf8').replace('{\n', '{\n  "imports": { "#utils/*": "./src/utils/*" },\n'));
if (n === '6') save('src/error/MathError.js', "export class MathError extends Error {}\n");
const list = [...walk('src'), ...(n === '9' ? walk('test/unit-tests') : [])].filter(f => !f.endsWith('MathError.js')); let seed = +n * 7919 + 1; const rnd = () => (seed = seed * 48271 % 2147483647) / 2147483647;
if (order === 'shuffled') for (let i = list.length - 1; i > 0; i--) { const j = Math.floor(rnd() * (i + 1)); [list[i], list[j]] = [list[j], list[i]] }
for (const f of list) { let s; try { s = fs.readFileSync(f, 'utf8') } catch { continue } const x = DO[n](s, f); if (x !== s) { nap(); save(f, x) } }
if (n === '9') { fs.renameSync('src/function/statistics/utils/improveErrorMessage.js', 'src/function/statistics/utils/clarifyError.js') }
