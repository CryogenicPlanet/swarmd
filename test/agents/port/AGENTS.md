# mathjs: moving to strict TypeScript

`src/` is moving from JavaScript to strict TypeScript, file by file. `.js` and `.ts` files work side by side.

For every file you convert:

1. Rename it with `git mv x.js x.ts`. Imports keep the `.js` ending, also for files that are `.ts` now. Do not change other files because of the rename.
2. Give it real types: every parameter, every exported function, and the dependencies that a `factory(...)` function receives. No `any`, `@ts-ignore`, `@ts-expect-error`, `@ts-nocheck` or `as unknown as`. Use `unknown` and narrow it where a value can be anything.
3. Do not change what the code does, the names it exports, or its comments.
4. Types that more than one file needs go in `src/types.ts`. Look there first, and add what is missing.
5. `npm run typecheck` must report no errors in the file.
6. Run the file's own tests, for example `npx mocha test/unit-tests/function/relational/smaller.test.js`.
7. Run `npm run format`. It formats all of `src/`.
8. Set the file's row in `MIGRATION.md` to `done`, with a few words on anything the next person should know.
