// Run in a clone of mathjs: .ts and .js files side by side, and the shared files of the job.
const fs = require('fs'), path = require('path');
const p = JSON.parse(fs.readFileSync('package.json', 'utf8'));
// Four type checks at a time: 24 at once would need more memory than most machines have.
Object.assign(p.scripts, { typecheck: 'bash -c \'flock "/tmp/typecheck-$((RANDOM % 4)).lock" tsc -p tsconfig.port.json\'', test: 'mocha test/unit-tests', format: 'prettier --write --log-level=warn src' });
fs.writeFileSync('package.json', JSON.stringify(p, null, 2) + '\n');
fs.writeFileSync('.mocharc.json', JSON.stringify({ ...JSON.parse(fs.readFileSync('.mocharc.json', 'utf8')), import: 'tsx' }, null, 2) + '\n');
fs.writeFileSync('tsconfig.port.json', JSON.stringify({ compilerOptions: { strict: true, target: 'ES2022', module: 'NodeNext', moduleResolution: 'NodeNext', allowJs: true, checkJs: false, noEmit: true, skipLibCheck: true, types: ['node'] }, include: ['src'] }, null, 2) + '\n');
fs.writeFileSync('src/types.ts', '// Types that more than one file needs.\n\n/** A function made by typed-function: it picks an implementation by the types of its arguments. */\nexport interface TypedFunction {\n  (...args: unknown[]): unknown\n  signatures: Record<string, (...args: unknown[]) => unknown>\n}\n');
const files = JSON.parse(fs.readFileSync('files.json', 'utf8')).map(f => f[0]);
fs.writeFileSync('MIGRATION.md', `# Moving to TypeScript\n\n| File | State | Notes |\n|---|---|---|\n${files.map(f => `| ${f} | todo | |`).join('\n')}\n`);
