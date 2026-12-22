// Run in a clone of validator.js: lets it build from .ts and .js files side by side.
const fs = require('fs');
const edit = (f, fn) => { const a = fs.readFileSync(f, 'utf8'), b = fn(a); if (a === b) throw Error(`${f} unchanged`); fs.writeFileSync(f, b) };
edit('package.json', s => {
  const p = JSON.parse(s);
  p.scripts['build:es'] += ' --extensions .js,.ts'; p.scripts['build:node'] += ' --extensions .js,.ts';
  Object.assign(p.scripts, { typecheck: 'tsc', test: 'npm run build && mocha --require ./register.js --reporter dot --recursive' });
  delete p.scripts.pretest; return JSON.stringify(p, null, 2) + '\n';
});
edit('.babelrc', s => s.replace(/\[\s*"@babel\/preset-env"/g, '"@babel/preset-typescript", $&').replace(/"@babel\/preset-typescript", (\["@babel\/preset-env"[\s\S]*?\}\])/g, '$1, "@babel/preset-typescript"'));
edit('build-browser.mjs', s => s.replace("import babelPresetEnv", "import { nodeResolve } from '@rollup/plugin-node-resolve';\nimport babelPresetEnv")
  .replace("input: 'src/index.js'", "input: fs.existsSync('src/index.ts') ? 'src/index.ts' : 'src/index.js'")
  .replace("plugins: [", "plugins: [\n    nodeResolve({ extensions: ['.ts', '.js'] }),").replace("babel({", "babel({\n      extensions: ['.ts', '.js'],")
  .replace(/(presets: \[)(\[babelPresetEnv[\s\S]*?\}\]),?\]/, "$1$2, '@babel/preset-typescript']"));
fs.writeFileSync('register.js', "require('@babel/register')({ extensions: ['.ts', '.js'] });\n");
