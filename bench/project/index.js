// Loads the interpreter in Node: const { Interpreter } = require('./index.js')
const fs = require('fs');
const path = require('path');
const source = ['acorn.js', 'interpreter.js'].map((f) => fs.readFileSync(path.join(__dirname, f), 'utf8')).join('\n');
module.exports = new Function('require', 'module', 'exports', source + '\n;return {Interpreter: Interpreter};').call(globalThis, require);
