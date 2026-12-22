# stdlib: moving to strict TypeScript

The packages under `packages/@stdlib` are moving from CommonJS JavaScript to strict TypeScript, package by
package. A package is converted when every file of its `lib/` and `test/` folders is. `.js` and `.ts`
files work side by side. `require('@stdlib/…')` finds a package by its folder under `packages/`.

For every package you convert:

1. Rename each file with `git mv x.js x.ts`.
2. Use `import` and `export`, never `module.exports`, and no default export. The package's `lib/index.ts`
   exports its value under the name in the package's row of `MIGRATION.md`, column `Export as`
   (`export { main as abs };`). Files inside the package use named exports too.
3. Update every file that takes this package or one of its files, in this package and in all others
   (`grep -rnE "['\"]@stdlib/math/base/special/abs['\"/]" packages`, and relative paths):
   - in a `.ts` file: `import { abs } from '@stdlib/math/base/special/abs';`
   - in a `.js` file: `var abs = require( '@stdlib/math/base/special/abs' ).abs;`
   A path that names a file ends in `.ts` once that file is TypeScript (`'./main.ts'`). Objects given to
   `proxyquire` as stand-ins, and what it returns, take the new shape too.
4. A package that is still JavaScript has no named export yet. In a `.ts` file, leave such a dependency as
   `import name = require('…');`, or `const name: Type = require('…');` where TypeScript cannot work out its
   type by itself. It is changed to `import { name }` when that package is converted.
5. Give it real types: every parameter and exported function, in tests too. No `any`, `@ts-ignore`,
   `@ts-expect-error`, `@ts-nocheck` or `as unknown as`. Use `unknown` and narrow it where a value can be
   anything, as tests that pass wrong values on purpose often need.
6. Do not change what the code does, what the tests check, or the comments.
7. Types that more than one package needs go in `packages/types.ts`. Look there first, and add what is missing.
8. `npm run typecheck` must report no errors in its files.
9. Run its tests, for example `npm test -- math/base/special/abs`.
10. Set the package's row in `MIGRATION.md` to `done`, with a few words on anything the next person should know.
