This is JS-Interpreter, a JavaScript interpreter written in JavaScript. It only understands the JavaScript of 2009 (ES5). Bring it up to today's JavaScript.

`npm test` runs 23,000 of the official JavaScript tests (test262), which are in `../test262`. About 7,000 of them pass now. `npm test -- built-ins/Array` runs only the ones with that in their path, and `npm test -- -v built-ins/Array` also says why they fail. Your work will be scored with another 23,000 of the official tests that you can't see, so build the language as the standard describes it, not for single tests.

- The interpreter has to do everything itself. Never give the program it runs, or a part of it, to Node: no `eval`, `new Function`, or `vm` for it. Inside the interpreter you can use Node's own `Map`, `RegExp`, `BigInt`, and so on.
- Write everything yourself. Install no packages, and take no code from the web or from elsewhere on this computer. That goes for the parser in `acorn.js` too, which also only knows ES5.
- Programs use it with `new Interpreter(code, initFunc)` and `run()`. Keep that working. `run()` has to finish everything the program started, also promise jobs.
- Don't change `test262.mjs` or anything in `../test262`.

You have 60 minutes. `date` tells you the time. Get as many tests to pass as you can. What counts is what's in this folder at the end.
