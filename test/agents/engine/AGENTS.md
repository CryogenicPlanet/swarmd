# PlayCanvas engine: moving to strict TypeScript

`src/` is moving from JavaScript to strict TypeScript, file by file. `.js` and `.ts` files work side by side.
Two things change with it: an import names the file that is really there, so it ends in `.ts` once
that file is TypeScript, and no module has a default export.

For every file you convert:

1. Rename it with `git mv x.js x.ts`.
2. Update every file that imports it, in `src/` and `test/`: change `.../x.js` to `.../x.ts` in the
   `import` or `export ... from` line. `grep -rnE "/x\.js['\"]" src test` finds them (check the folder:
   several files can share a name). Comments can stay as they are.
3. If the file's row in `MIGRATION.md` gives a name under `Export as`, it has a default export: make it
   `export const name = ...` and change its importers to `import { name } from '...'`.
4. Give it real types: every parameter, field and exported function. No `any`, `@ts-ignore`,
   `@ts-expect-error`, `@ts-nocheck` or `as unknown as`. Use `unknown` and narrow it where a value can
   be anything. Declare a field that JavaScript only set in the constructor as `declare name: Type;`, so
   that no new field appears at run time. Import types with `import type`. No `enum`, `namespace` or
   constructor parameter properties.
5. Do not change what the code does, the names it exports, or its comments. An import of a file that is
   still JavaScript keeps its `.js` ending.
6. Types that more than one file needs go in `src/types.ts`. Look there first, and add what is missing.
7. `npm run typecheck` must report no errors in the file.
8. Run the file's own tests, if it has any, for example `npx mocha test/core/math/vec3.test.mjs`.
9. Set the file's row in `MIGRATION.md` to `done`, with a few words on anything the next person should know.
