// Plays ten real changes into one folder again, without any agent: replay.mjs <folder with <name>/{src,test} and base/> <project copy> <window ms> <hold ms> <seed>
// Each of ten programs starts at a random moment in the window. For each file of its change it reads the file as it is now, puts its change in,
// waits (hold: the time between an agent's read and its save), and writes the whole file. Programs with hold 0 take a few ms from read to write.
import fs from 'node:fs'; import path from 'node:path'; import os from 'node:os'; import { spawn, spawnSync } from 'node:child_process';
if (process.argv[2] === 'one') {
  const [, , , from, work, name, start, hold] = process.argv; const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'replay-')); const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  await sleep(start - Date.now());
  for (const f of JSON.parse(fs.readFileSync(`${from}/${name}.files.json`))) {
    const mine = `${from}/${name}/${f}`, base = `${from}/base/${f}`, to = `${work}/${f}`;
    if (!fs.existsSync(base)) { fs.writeFileSync(to, fs.readFileSync(mine)); continue; }
    fs.writeFileSync(`${tmp}/now`, fs.readFileSync(to)); // read it now
    const r = spawnSync('git', ['merge-file', '-p', '--union', `${tmp}/now`, base, mine], { maxBuffer: 1e8 }); await sleep(+hold);
    fs.writeFileSync(to, r.stdout); // and save it
  }
  if (process.env.THEN) spawnSync('bash', ['-c', process.env.THEN], { cwd: work }); // what the agent runs when it's done, such as a formatter
  fs.rmSync(tmp, { recursive: true });
} else {
  const [from, work, window, hold, seed] = process.argv.slice(2); let s = +seed * 7919 + 1; const rnd = () => ((s = (s * 48271) % 2147483647) / 2147483647);
  const names = fs.readdirSync(from).filter((n) => n.endsWith('.files.json')).map((n) => n.slice(0, -11)), t = Date.now() + 700;
  await Promise.all(names.map((n) => new Promise((r) => spawn(process.execPath, [import.meta.filename, 'one', from, work, n, String(t + rnd() * window), hold], { stdio: 'inherit' }).on('exit', r))));
}
