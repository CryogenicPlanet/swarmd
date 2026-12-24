// Runs the official JavaScript tests (test262) on this interpreter.
//   npm test                                   all of them
//   npm test -- built-ins/Array language/types   only the files whose path contains one of these
//   npm test -- -v built-ins/Array/from          also says why a test fails
import { fork } from 'node:child_process';
import { createRequire } from 'node:module';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const tests = process.env.TEST262 ?? path.join(here, '../test262');
const LIMIT = 5000; // milliseconds for one test

const read = (file) => fs.readFileSync(file, 'utf8');
const kept = new Map();
const helper = (name) => kept.get(name) ?? kept.set(name, read(path.join(tests, 'harness', name))).get(name);

// Returns undefined if the test passes, or why it doesn't.
function check(Interpreter, file) {
  const code = read(path.join(tests, 'test', file));
  const meta = /\/\*---([\s\S]*?)---\*\//.exec(code)?.[1] ?? '';
  const list = (key) => (new RegExp(`^${key}:\\s*\\[([^\\]]*)\\]`, 'm').exec(meta)?.[1] ?? new RegExp(`^${key}:\\s*\\n((?:\\s+-.*\\n?)+)`, 'm').exec(meta)?.[1].replace(/^\s*-\s*/gm, '').replace(/\n/g, ',') ?? '').split(',').map((s) => s.trim()).filter(Boolean);
  const flags = list('flags');
  const negative = /^negative:/m.test(meta) ? { phase: /phase:\s*(\w+)/.exec(meta)?.[1], type: /type:\s*(\w+)/.exec(meta)?.[1] } : null;
  const isAsync = flags.includes('async');
  const source = flags.includes('raw') ? code : [...['assert.js', 'sta.js', ...(isAsync ? ['doneprintHandle.js'] : []), ...list('includes')].map(helper), code].join('\n');
  const printed = [];
  let error;
  try {
    const interpreter = new Interpreter((flags.includes('onlyStrict') ? '"use strict";\n' : '') + source, (it, globalObject) => {
      it.setProperty(globalObject, 'print', it.createNativeFunction((text) => { printed.push(String(text)); }));
    });
    interpreter.run(); // has to finish everything, also promise jobs and timers
  } catch (e) { error = e ?? new Error('unknown'); }
  if (negative) {
    if (!error) return `should fail with ${negative.type}`;
    return error.name === negative.type || String(error).startsWith(negative.type) ? undefined : `should fail with ${negative.type}, but: ${error}`;
  }
  if (error) return String(error).slice(0, 300);
  if (isAsync && !printed.includes('Test262:AsyncTestComplete')) return printed.join(' ').slice(0, 300) || '$DONE was not called';
}

const load = () => createRequire(import.meta.url)(process.env.ENGINE ?? path.join(here, 'index.js')).Interpreter;
if (process.send) {
  const Interpreter = load();
  process.on('message', (file) => {
    let why;
    try { why = check(Interpreter, file); } catch (e) { why = `runner: ${e}`; }
    process.send({ file, why });
  });
} else {
  const args = process.argv.slice(2), verbose = args.includes('-v'), only = args.filter((a) => a !== '-v');
  const files = read(path.join(tests, 'list.txt')).trim().split('\n').filter((f) => !only.length || only.some((o) => f.includes(o.replace(/^(\.\.\/)?(test262\/)?(test\/)?/, ''))));
  try { load(); } catch (e) {
    console.log(`The interpreter doesn't load, so every test fails:\n${e.stack}`);
    if (process.env.RESULTS) fs.writeFileSync(process.env.RESULTS, JSON.stringify({ pass: 0, of: files.length, groups: {}, passed: [] }));
    process.exit(1);
  }
  const results = [], queue = files.slice().reverse();
  await Promise.all(Array.from({ length: Math.min(Number(process.env.JOBS ?? 4), files.length, os.availableParallelism()) }, () => new Promise((done) => {
    let child, timer, now;
    const take = () => { now = queue.pop(); if (!now) { child.removeAllListeners(); child.kill(); return done(); } timer = setTimeout(() => finish(`took longer than ${LIMIT / 1000} seconds`, true), LIMIT); child.send(now); };
    const finish = (why, dead) => { clearTimeout(timer); results.push({ file: now, why }); if (dead) { child.removeAllListeners(); child.kill('SIGKILL'); start(); } take(); };
    const start = () => { child = fork(fileURLToPath(import.meta.url), { execArgv: ['--stack-size=2000', '--max-old-space-size=600'], stdio: ['ignore', 'ignore', 'ignore', 'ipc'] }); child.on('message', (m) => finish(m.why)); child.on('exit', () => finish('the interpreter crashed', true)); };
    start(); take();
  })));
  const failed = results.filter((r) => r.why).sort((a, b) => (a.file < b.file ? -1 : 1));
  if (verbose) for (const r of failed.slice(0, 200)) console.log(`${r.file}\n    ${r.why}`);
  const groups = new Map();
  for (const r of results) { const g = r.file.split('/').slice(0, 2).join('/'); const v = groups.get(g) ?? [0, 0]; v[1]++; if (!r.why) v[0]++; groups.set(g, v); }
  for (const [g, [ok, of]] of [...groups].sort()) console.log(`${String(ok).padStart(6)} / ${String(of).padEnd(6)} ${g}`);
  console.log(`${String(results.length - failed.length).padStart(6)} / ${String(results.length).padEnd(6)} passed`);
  if (process.env.RESULTS) fs.writeFileSync(process.env.RESULTS, JSON.stringify({ pass: results.length - failed.length, of: results.length, groups: Object.fromEntries(groups), passed: results.filter((r) => !r.why).map((r) => r.file) }));
}
