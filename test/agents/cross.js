// Several big changes at once, each through the whole of mathjs, so that files are changed by several agents.
//   JOB=cross-script  ten changes that a script can make. An agent does make them with scripts, in seconds.
//   JOB=cross-read    four changes for which somebody has to read every function
//   node cross.js whole <dir> | one <n> <dir>   the prompt for one agent that does all of it, or for the agent of change n
//   FREE=1: doesn't forbid subagents
//   node cross.js count                         how many changes there are
//   node cross.js base <dir>                    writes cross.json: which files each change is about (prepare-cross.sh)
//   node cross.js left <dir>                    changes that are not complete, and whether the tests fail
//   node cross.js check <dir>
const fs = require('fs'), path = require('path'), cp = require('child_process');
const [cmd, a, b] = process.argv.slice(2);
const walk = d => fs.readdirSync(d, { withFileTypes: true }).flatMap(e => e.isDirectory() ? walk(path.join(d, e.name)) : e.name.endsWith('.js') ? [path.join(d, e.name)] : []);
const count = (s, r) => (s.match(r) || []).length;
const utils = (f, s) => [...s.matchAll(/^(?:import|export)[^'"]*?from '(\.{1,2}\/[^']+)'/gm)].filter(m => path.join(path.dirname(f), m[1]).startsWith('src/utils/')).length;
const HEADER = '// Part of math.js. Licensed under Apache-2.0.', HELPERS = { deepMap: 'mapDeep', containsCollections: 'hasCollections', arraySize: 'sizeOfArray', improveErrorMessage: 'clarifyError' };
const old = new RegExp(`\\b(${Object.keys(HELPERS).join('|')})\\b`, 'g'), now = new RegExp(`\\b(${Object.values(HELPERS).join('|')})\\b`, 'g');
// about: how many places of it a file has. done: whether all of them are as asked, given that number.
const SCRIPT = [
  ['File header', `Make \`${HEADER}\` the first line of every .js file in src/.`,
    () => 1, s => s.startsWith(HEADER + '\n') && count(s, /Part of math\.js\. Licensed/g) === 1],
  ['Import paths', 'Outside of src/utils, import everything in src/utils as `#utils/...`, for example `#utils/factory.js` and not `../../utils/factory.js`. Set that up under "imports" in package.json. Folders called utils in other places stay as they are.',
    (s, f) => f.startsWith('src/utils/') ? 0 : utils(f, s), (s, n, f) => utils(f, s) === 0 && count(s, /from '#utils\//g) >= n],
  ['Rename `name`', 'Rename the top-level constant `name` (as in `const name = \'add\'`) to `functionName` in every file in src/ that has it, with all its uses.',
    s => count(s, /^const name = /gm), s => !/^const name = /m.test(s) && /^const functionName = /m.test(s)],
  ['Rename `dependencies`', 'Rename the top-level constant `dependencies` to `requires` in every file in src/ that has it, with all its uses.',
    s => count(s, /^const dependencies = /gm), s => !/^const dependencies = /m.test(s) && /^const requires = /m.test(s)],
  ['JSDoc returns', 'Use `@returns` and not `@return` in all comments in src/.',
    s => count(s, /@return\b/g), (s, n) => !/@return\b/.test(s) && count(s, /@returns\b/g) >= n],
  ['JSDoc see', 'In the comments in src/, replace every "See also:" section by one line with a tag at the same place: ` * @see subtract, sum`.',
    s => count(s, /^\s*\* See also:/gm), (s, n) => !/^\s*\* See also:/m.test(s) && count(s, /^\s*\* @see \w/gm) >= n],
  ['Error class', 'Add `src/error/MathError.js` with a class `MathError` that extends `Error` and leaves its `name` as `Error`. Throw it in place of every plain `throw new Error(...)` in src/. TypeError, RangeError and other classes stay.',
    s => count(s, /throw new Error\(/g), (s, n) => !/throw new Error\(/.test(s) && count(s, /throw new MathError\(/g) >= n && (/import .*MathError.* from /.test(s) || !/^(?!.*\/\/).*throw new MathError\(/m.test(s))],
  ['Category', 'At the end of every file in src/function/ that exports a `create...` function, add `export const category = \'arithmetic\'`, with the name of its folder directly under src/function/.',
    (s, f) => +(f.startsWith('src/function/') && /^export const create/m.test(s)), (s, n, f) => count(s, /^export const category = /gm) === 1 && s.includes(`export const category = '${f.split('/')[2]}'`)],
  ['Complexity', 'Every function in src/function/ whose comment has a "Syntax:" section gets a line ` * @complexity O(n), n is the number of elements` in that comment, right before its first `@param` (or at its end). Read the code and write what is true for that function.',
    (s, f) => f.startsWith('src/function/') ? count(s, /\* Syntax:/g) : 0, (s, n) => count(s, /^\s*\* @complexity O\(.+/gm) >= n],
  ['Rename helpers', `Rename these helpers everywhere in src/ and test/, with their files where a file has the same name: ${Object.entries(HELPERS).map(([x, y]) => `\`${x}\` to \`${y}\``).join(', ')}.`,
    s => count(s, old), (s, n) => count(s, old) === 0 && count(s, now) >= n],
];
// What JOB=cross-read asks, looked up in the parsed code: [functions without a comment, one-letter names, classes thrown].
const parsed = new Map();
const facts = s => { if (parsed.has(s)) return parsed.get(s); const at = f => require(path.resolve('node_modules', f)), out = { bare: 0, all: 0, short: 0, thrown: new Set() };
  let t; try { t = at('acorn').parse(s, { ecmaVersion: 'latest', sourceType: 'module' }) } catch { t = null }
  const exported = new Set(!t ? [] : t.body.flatMap(n => n.type !== 'ExportNamedDeclaration' ? [] : [...(n.declaration?.declarations || []).map(d => d.id.name), ...n.specifiers.map(s => s.local.name)]));  // others use these names
  if (!t) out.broken = true; else at('acorn-walk').full(t, n => {
    if (n.type === 'FunctionDeclaration') { out.all++; if (!/\*\/\s*(\/\/[^\n]*\s*)*(export\s+(default\s+)?)?$/.test(s.slice(0, n.start))) out.bare++ }
    if (n.type === 'ThrowStatement' && n.argument.type === 'NewExpression') out.thrown.add(n.argument.callee.name);
    for (const x of [.../Function/.test(n.type) ? n.params : [], ...n.type === 'VariableDeclarator' ? [n.id] : []]) if (x.type === 'Identifier' && /^[a-hl-wzA-Z]$/.test(x.name) && !exported.has(x.name)) out.short++ });
  parsed.set(s, out); return out };
const READ = [
  ['Comments', 'Every `function name(...)` in src/ gets a JSDoc comment right above it if it has none: one or two sentences on what it does and why it is there, `@param` with a type for each parameter, and `@returns`. Read the function and write what is true.',
    s => facts(s).bare, s => !facts(s).broken && facts(s).bare === 0],
  ['Names', 'No parameter and no variable in src/ has a name of one letter, other than `i`, `j`, `k`, `x` and `y`. Give each one a name that says what it holds.',
    s => facts(s).short, s => !facts(s).broken && facts(s).short === 0],
  ['Errors', 'Every function in src/ that throws says so in the comment above it: a line `@throws {TypeError} when ...` for each class of error it throws itself, and in which case.',
    s => facts(s).thrown.size, s => !facts(s).broken && [...facts(s).thrown].every(c => new RegExp(`@throws \\{${c.replace(/[$]/g, '\\$')}\\}`).test(s))],
  SCRIPT.find(c => c[0] === 'Complexity'),
];
const CHANGES = process.env.JOB === 'cross-read' ? READ : SCRIPT;
const LAST = CHANGES.length; // the job after the last change: the tests
const read = f => { try { return fs.readFileSync(f, 'utf8') } catch { return null } };
const moved = f => f.replace(/[^/.]+(?=\.js$|\.test\.js$)/, n => HELPERS[n] || n);
const files = d => { process.chdir(d); return [...walk('src'), ...walk('test/unit-tests')] };
const state = d => { files(d); const base = JSON.parse(read('cross.json'));
  return base.map((l, i) => ({ all: l.length, places: l.reduce((n, x) => n + x[1], 0), bad: l.filter(([f, n]) => { const g = read(f) !== null ? f : moved(f), s = read(g); return s === null || /^(<<<<<<<|>>>>>>>)/m.test(s) || !CHANGES[i][3](s, n, g) }) })) };
const tests = d => { const r = cp.spawnSync('npx', ['mocha', 'test/unit-tests'], { cwd: d, encoding: 'utf8', timeout: 300000, maxBuffer: 1 << 28, env: { ...process.env, PATH: `${d}/node_modules/.bin:${process.env.PATH}` } }), out = (r.stdout || '') + (r.stderr || ''), k = w => +(new RegExp(`(\\d+) ${w}`).exec(out) || [0, 0])[1]; return { pass: k('passing'), fail: k('failing'), out } };
const rules = 'Run `npx prettier --write` on the files you changed. `npx mocha test/unit-tests` must pass at the end. Do not commit, revert, restore, check out or stash anything.';
const again = d => { const t = JSON.parse(read(path.join(d, '../todo.json')) || 'null'); return t && new Map(t) };
const more = (t, i) => t && t.get(i) ? `\nMost of this is done already. Not yet: ${t.get(i)}` : '';
if (cmd === 'count') console.log(LAST + 1);
if (cmd === 'base') { const l = files(a).map(f => [f, read(f)]); fs.writeFileSync('cross.json', JSON.stringify(CHANGES.map(([n, , about]) => l.filter(([f]) => n === 'Rename helpers' || f.startsWith('src/')).map(([f, s]) => [f, about(s, f)]).filter(x => x[1])))) }
if (cmd === 'whole') { const t = again(path.resolve(a)); const l = CHANGES.map((c, i) => [c, i]).filter(([, i]) => !t || t.has(i));
  if (!t || t.size) console.log(`Make ${t ? 'the rest of these' : `these ${LAST === 10 ? 'ten' : 'four'}`} changes to this project, each of them through the whole codebase:\n\n${l.map(([c, i]) => `${i + 1}. ${c[1]}${more(t, i)}`).join('\n')}${t && t.has(LAST) ? `\n\nThe unit tests fail: ${t.get(LAST)}` : ''}\n\nKeep what the code does. ${rules}${process.env.FREE ? '' : ' You are the only one working on this. Do not launch other agents.'} Keep going until all of it is done and in this folder. Then reply with one short line.`) }
if (cmd === 'one') { const i = +a, t = again(path.resolve(b));
  if ((!t && i < LAST) || (t && t.has(i))) console.log(`${i === LAST ? `Other agents made big changes to this project. Now the unit tests fail: ${t.get(LAST)}\nFind out why and fix it.` : `Make this change through the whole codebase: ${CHANGES[i][1]}${more(t, i)}`}\n\nKeep what the code does. Other agents make other big changes to the same files at the same time, in this same project. Leave their changes in place, and don't make them yourself. ${rules} If a test fails because of somebody else's change that is half done, go on.${process.env.FREE ? '' : ' Do not launch other agents.'} Keep going until your change is complete in every file. Then reply with one short line.`) }
if (cmd === 'left') { const d = path.resolve(a), s = state(d), l = s.map((x, i) => [i, x.bad.length ? `${x.bad.length} of ${x.all} files, such as ${x.bad.slice(0, 5).map(y => y[0]).join(', ')}` : '']).filter(x => x[1]), t = tests(d);
  if (!l.length && (t.fail || t.pass < 6000)) l.push([LAST, `${t.fail} failing, ${t.pass} passing. ${t.out.slice(t.pass ? t.out.indexOf('failing') : 0).slice(0, 1200)}`]); console.log(JSON.stringify(l)) }
if (cmd === 'check') { const d = path.resolve(a), s = state(d), t = tests(d), bad = s.reduce((n, x) => n + x.bad.length, 0), all = s.reduce((n, x) => n + x.all, 0);
  const marked = cp.spawnSync('grep', ['-rlE', '^(<<<<<<<|>>>>>>>)', 'src', 'test', 'package.json'], { cwd: d, encoding: 'utf8' }).stdout.trim().split('\n').filter(Boolean);
  console.log(`   pieces of work kept ${all - bad}/${all}  (a piece: one change in one file)`); s.forEach((x, i) => console.log(`     ${CHANGES[i][0]}: ${x.all - x.bad.length}/${x.all} files, ${x.places} places${x.bad.length ? '  MISSING ' + x.bad.slice(0, 6).map(y => y[0]).join(' ') : ''}`));
  console.log(`   conflict markers: ${marked.join(' ') || 'none'}   tests ${t.pass}/6723 failing ${t.fail}${t.pass ? '' : '  WOULD NOT START: ' + (t.out.split('\n').find(l => /Error/.test(l)) || '').slice(0, 200)}`) }
