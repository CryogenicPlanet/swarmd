# Shop API

A small shop backend on Express. Data lives in memory (`src/store.js`).

- One file per area in `src/`: `products.js`, `orders.js`, `customers.js`, `reports.js`.
  Each exports its handlers. A handler reads the data from `req.app.locals.store`.
- `src/routes.js` lists every route.
- Money is in cents. Errors are `{ "error": "<message>" }`.
- Tests are in `test/`, one file per area. Run them with `npm test`.
- Every endpoint has a row in `docs/api.md` and a line in `CHANGELOG.md`.
