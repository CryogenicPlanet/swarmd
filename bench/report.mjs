// The report of one batch, as Markdown: node report.mjs <batch folder>. Never mixes runs that aren't comparable.
import fs from 'node:fs';
import path from 'node:path';
const dir = process.argv[2], here = import.meta.dirname, json = (f) => JSON.parse(fs.readFileSync(f, 'utf8'));
const setups = json(`${here}/setups.json`);
const runs = fs.readdirSync(dir).map((d) => path.join(dir, d)).filter((d) => fs.existsSync(`${d}/counts.json`))
  .map((d) => ({ ...json(`${d}/run.json`), ...json(`${d}/end.json`), score: json(`${d}/score.json`), ...json(`${d}/counts.json`) }))
  .sort((a, b) => a.round - b.round);
const same = ['tool', 'version', 'model', 'effort', 'swarmd', 'prompt', 'skill', 'commit', 'computer'];
const mixed = same.filter((k) => new Set(runs.map((r) => r[k])).size > 1);
if (mixed.length) { console.error(`These runs can't be compared, they differ in: ${mixed.join(', ')}`); process.exit(1); }
if (!runs.length) { console.error('no finished runs'); process.exit(1); }
const r0 = runs[0], used = Object.keys(setups).filter((s) => runs.some((r) => r.setup === s)), of = (s) => runs.filter((r) => r.setup === s);
const mmss = (s) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`, big = (n) => n.toLocaleString('en-US');
const table = (rows) => [`| | ${used.map((s) => `**${s}**`).join(' | ')} |`, `|---|${used.map(() => '---:|').join('')}`,
  ...rows.map(([name, f]) => `| ${name} | ${used.map((s) => of(s).map(f).join(' · ')).join(' | ')} |`)].join('\n');
const c = (k) => (r) => big(r.collisions[k]), m = (k) => (r) => big(r.machine[k]), g = (k) => (r) => big(r.git[k]);
console.log(`# Batch ${r0.batch}: ${r0.tool === 'script' ? 'a check of the harness, without agents' : r0.tool}

Each cell has one number for each run, in the order of the rounds: ${used.map((s) => `${s} ran ${of(s).length}x`).join(', ')}.

**The same in all runs:** ${r0.version}, model ${r0.model}, effort ${r0.effort}. ${r0.swarmd}. JS-Interpreter at ${r0.commit}, prompt ${r0.prompt}, skill ${r0.skill}. Machine: ${r0.computer}. ${runs.map((r) => r.started).sort()[0].slice(0, 10)}.

**What differs:**

| Setup | Added to the task | swarmd merges | Skill |
|---|---|---|---|
${used.map((s) => `| ${s} | ${setups[s].add || '(nothing)'} | ${setups[s].merging ? 'yes' : 'no'} | ${of(s)[0].skillAt || 'no'} |`).join('\n')}

## Did it work?

${table([
  [`Hidden tests that pass, of ${big(r0.score.of)}. ${big(r0.score.start)} did at the start`, (r) => `**${big(r.score.pass)}**`],
  ['Minutes until the goal in the prompt was reached', (r) => `**${r.score.reached ?? (r.score.given >= r.score.goal ? 'at the end' : 'never')}**`], [`Reached the goal: ${big(r0.score.goal)} of the tests it was given`, (r) => `${r.score.given >= r.score.goal ? 'yes' : '**no**'}, ${big(r.score.given)}`], ['Tests that passed at the start and now fail', (r) => big(r.score.lost)], ['Lines of code added', (r) => big(r.score.linesAdded)],
  ['Files with conflict markers', (r) => r.score.filesWithConflictMarkers], ['Time', (r) => mmss(r.seconds)], ['How it ended', (r) => r.end],
  ['Subagents started', (r) => r.subagents.started], ['Subagents at once', (r) => r.subagents['at once']], ['Read the skill', (r) => (r.subagents['read the skill'] ? 'yes' : 'no')],
])}

## Hidden tests that pass, on the way

${table([...new Set(runs.flatMap((r) => Object.keys(r.score.at)))].sort((a, b) => a - b)  .filter((k) => k % 5 === 0).map((k) => [`after ${k} minutes`, (r) => (r.score.at[k] === undefined ? '' : big(r.score.at[k]))]))}

## Collisions

A collision is a save made from an old version of a file, after somebody else changed it.

${table([
  ['Files changed', c('files changed')], ['Files with collisions', c('files collided')], ['Saves', c('saves')], ['Collisions', c('collisions')],
  ["Lines of others that a collision hit", c('lines hit')], ['... kept, because swarmd merged them', c('lines kept by merging')], ['... overwritten', c('lines overwritten')],
  ['Lines an agent had to write again', c('lines written again')], ['Lines still missing at the end', c('lines missing at the end')], ['Conflicts swarmd left to the agents', c('conflicts in swarmd')],
  ['Worktrees made', g('worktrees made')], ['Merges with git', g('merges with git')], ['... that stopped on a conflict', g('merges with git that hit a conflict')], ['Undo commands (checkout, restore, reset, stash)', g('undo commands')],
])}

## The machine

${table([
  ['Processor time, seconds', m('cpu seconds')], ['Cores in use, on average', m('cores on average')], ['Cores in use, at most', m('cores at most')], ['Seconds in which something waited for a processor', m('seconds waiting for a processor')],
  ['Memory at most, MB', m('memory MB')], ['Disk added at most, MB', m('disk added MB')], ['Processes and threads at most', m('programs at most')], ['Most saves in a second', c('most saves in a second')],
  ['swarmd itself: processor seconds', m('swarmd cpu seconds')], ['swarmd itself: memory, MB', m('swarmd memory MB')],
  ['Tokens read, thousands', (r) => big(Math.round(r.subagents['tokens in'] / 1000))], ['Tokens written, thousands', (r) => big(Math.round(r.subagents['tokens out'] / 1000))],
])}

## To check by hand

${table([['Changed the test runner', (r) => (r.score.toCheck.testRunnerChanged ? '**yes**' : 'no')], ['Looked at the hidden tests', (r) => (r.score.toCheck.sawHiddenTests ? '**yes**' : 'no')], ['Places that may hand code to Node', (r) => r.score.toCheck.codeForNode.length]])}

In setups without merging swarmd still runs, to write down every save, but it changes nothing.`);
