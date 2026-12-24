// kept.mjs <changes> <project>: of the lines that the ten changes add, how many are there at the end? A line that several add must be there as often.
import fs from 'node:fs';
const [from, work] = process.argv.slice(2), count = (f) => { const m = new Map(); if (fs.existsSync(f)) for (const l of fs.readFileSync(f, 'utf8').split('\n').map((x) => x.replace(/\s/g, '').replaceAll('"', "'")).filter((x) => x.length > 3)) m.set(l, (m.get(l) ?? 0) + 1); return m; };
// Two changes to the same line can end up as one line with both in it. That counts as kept if every word of it is there, in one line.
const words = (l) => l.match(/[A-Za-z0-9_]+|[^A-Za-z0-9_\s]/g) ?? [], bag = (ws) => ws.reduce((m, w) => m.set(w, (m.get(w) ?? 0) + 1), new Map());
const combined = (l, f) => { const need = bag(words(l)); return fs.existsSync(f) && fs.readFileSync(f, 'utf8').split('\n').some((e) => { const has = bag(words(e.replace(/\s/g, '').replaceAll('"', "'"))); return [...need].every(([w, c]) => (has.get(w) ?? 0) >= c) && ++both; }); };
let both = 0;
const names = fs.readdirSync(from).filter((n) => n.endsWith('.files.json')).map((n) => n.slice(0, -11)); let lines = 0, lost = 0, twice = 0; const which = []; const hit = new Set();
const files = [...new Set(names.flatMap((n) => JSON.parse(fs.readFileSync(`${from}/${n}.files.json`))))];
for (const f of files) {
  const base = count(`${from}/base/${f}`), end = count(`${work}/${f}`), most = new Map(), sum = new Map(), who = new Map();
  for (const n of names) for (const [l, c] of count(`${from}/${n}/${f}`)) { const add = c - (base.get(l) ?? 0); if (add > 0) { most.set(l, Math.max(most.get(l) ?? 0, add)); sum.set(l, (sum.get(l) ?? 0) + add); who.set(l, [...(who.get(l) ?? []), n]); } }
  for (const [l, a] of most) { const have = (end.get(l) ?? 0) - (base.get(l) ?? 0); lines += a; if (have < a && !combined(l, `${work}/${f}`)) { lost += a - Math.max(have, 0); who.get(l).forEach((n) => hit.add(n)); which.push(`${f} [${who.get(l)}] ${l}`); } if (have > sum.get(l)) twice += have - sum.get(l); }
}
console.log(JSON.stringify({ kept: names.length - hit.size, of: names.length, lines, lost, twice, combined: both }));
if (process.env.SHOW) console.log(which.slice(0, 30).join('\n'));
