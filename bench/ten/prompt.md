This is marked, a Markdown parser. Add an option to it, `OPTION`, that is off by default:

FEATURE

Build it into the parser in `src/`, the way the syntax it already has is built in, not as an extension. When the option is off, nothing changes. Add tests for it in `test/unit/OPTION.test.js`. You're done when your tests and `npm test` pass.
