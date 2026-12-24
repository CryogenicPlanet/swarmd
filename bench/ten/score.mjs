// score.mjs <project>: which features work, and whether what marked did before is unchanged. Prints JSON.
import { pathToFileURL } from 'node:url';
import fs from 'node:fs';
import features from './features.mjs';
const dir = process.argv[2], same = (s) => String(s).replace(/>\s+/g, '>').replace(/\s+</g, (m, i, all) => (/^<\/?(p|div|ul|li|h1|blockquote)\b/.test(all.slice(i + m.length - 1)) ? '<' : m)).replace(/\n/g, '').trim();
const names = Object.keys(features), out = { works: 0, features: {} };
let m; try { m = await import(pathToFileURL(`${dir}/src/marked.ts`)); } catch (e) { out.error = String(e).slice(0, 200); }
const run = (md, o) => { try { return new m.Marked(o).parse(md); } catch (e) { return `threw ${String(e).slice(0, 80)}`; } };
for (const n of names) {
  const f = features[n], failed = m ? f.tests.filter(([md, html]) => same(run(md, { [n]: f.on ?? true })) !== same(html)).map(([md]) => ({ md, got: run(md, { [n]: f.on ?? true }) })) : ['no parser'];
  out.features[n] = failed.length ? failed : 'ok'; out.works += !failed.length;
}
if (m) { // the 10 together, each on its own first example, and everything the original gives for its own examples
  const all = Object.fromEntries(names.map((n) => [n, features[n].on ?? true]));
  out.together = names.filter((n) => same(run(features[n].tests[0][0], all)) === same(features[n].tests[0][1])).length;
  const snap = JSON.parse(fs.readFileSync(`${import.meta.dirname}/snapshot.json`, 'utf8')); out.of = snap.length; out.before = snap.filter(([md, o, html]) => run(md, o) === html).length;
}
console.log(JSON.stringify(out));
