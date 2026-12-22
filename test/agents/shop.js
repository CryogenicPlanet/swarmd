// One job that splits up: add 24 endpoints to the small shop API in shop/.
//   node shop.js whole            the job as one prompt, for a single agent
//   node shop.js one <n>          feature n as a prompt, for one agent of a swarm
//   node shop.js jobs             what to look for in the files, as JSON
//   node shop.js check <dir>      score a finished project: four points per feature
const fs = require('fs'), path = require('path'), cp = require('child_process');
const F = [];
// area, handler, method, path, what it does (docs row), rules, requests with the wanted answers.
const f = (area, fn, method, url, title, rules, ...cases) => F.push({ area, fn, method, url, title, rules, cases });
const e = error => ({ error });
const N = 'If the ID does not exist: 404 ';

f('products', 'searchProducts', 'GET', '/products/search', 'Search products by name or tag', "Query `q`. Returns the products whose name or one of whose tags contains `q`, ignoring upper and lower case, sorted by name. If `q` is missing or empty: 400 `q is required`.",
  ['GET', '/products/search?q=TEA', 200, b => b.map(p => p.id).join() === '7,2'], ['GET', '/products/search', 400, e('q is required')], ['GET', '/products/search?q=gift', 200, b => b.map(p => p.id).join() === '5,1,3']);
f('products', 'lowStock', 'GET', '/products/low-stock', 'Products that are running out', "Query `under`, 5 if not given. Returns the products with stock below `under`, lowest stock first, then lowest id. If `under` is not a whole number of 0 or more: 400 `under must be a whole number`.",
  ['GET', '/products/low-stock', 200, b => b.map(p => p.id).join() === '8,4,2,6'], ['GET', '/products/low-stock?under=1', 200, b => b.map(p => p.id).join() === '8'], ['GET', '/products/low-stock?under=-1', 400, e('under must be a whole number')]);
f('products', 'listCategories', 'GET', '/products/categories', 'Categories with their price range', "Returns `[{ category, count, cheapest, dearest }]` sorted by category. `count` is the number of products; `cheapest` and `dearest` are prices.",
  ['GET', '/products/categories', 200, [{ category: 'home', count: 3, cheapest: 1550, dearest: 6400 }, { category: 'kitchen', count: 3, cheapest: 925, dearest: 3450 }, { category: 'office', count: 2, cheapest: 799, dearest: 4999 }]]);
f('products', 'similarProducts', 'GET', '/products/:id/similar', 'Up to three similar products', "Scores every other product: 2 for the same category plus 1 for each tag they share. Returns up to three with a score above 0 as `[{ id, name, score }]`, highest score first, then lowest id. " + N + '`product not found`.',
  ['GET', '/products/2/similar', 200, [{ id: 1, name: 'Mug', score: 3 }, { id: 7, name: 'Green tea', score: 3 }, { id: 8, name: 'Vase', score: 1 }]], ['GET', '/products/99/similar', 404, e('product not found')]);
f('products', 'restockProduct', 'POST', '/products/:id/restock', 'Add stock to a product', "Body `{ qty }`. Adds `qty` to the stock and returns the product. If `qty` is not a whole number above 0: 400 `qty must be a positive whole number`. " + N + '`product not found`.',
  ['POST', '/products/8/restock', { qty: 7 }, 200, b => b.id === 8 && b.stock === 7], ['GET', '/products/8', 200, b => b.stock === 7], ['POST', '/products/8/restock', { qty: 1.5 }, 400, e('qty must be a positive whole number')], ['POST', '/products/99/restock', { qty: 1 }, 404, e('product not found')]);
f('products', 'changePrices', 'POST', '/products/price-change', 'Change all prices in a category by a percentage', "Body `{ category, percent }`. Changes every price in the category by that percentage, rounded to the nearest cent, and returns `{ changed }`, the number of products. If no product has that category: 400 `unknown category`. If `percent` is not a number from -90 to 500: 400 `percent must be from -90 to 500`.",
  ['POST', '/products/price-change', { category: 'office', percent: 10 }, 200, { changed: 2 }], ['GET', '/products/3', 200, b => b.price === 879], ['GET', '/products/4', 200, b => b.price === 5499], ['POST', '/products/price-change', { category: 'x', percent: 10 }, 400, e('unknown category')], ['POST', '/products/price-change', { category: 'home', percent: -95 }, 400, e('percent must be from -90 to 500')]);

f('orders', 'orderTotal', 'GET', '/orders/:id/total', 'What an order costs with shipping', "Returns `{ units, subtotal, shipping, total }`. `units` is all quantities added up, `subtotal` the items' cost. `shipping` is 0 if the subtotal is 5000 or more, otherwise 499. " + N + '`order not found`.',
  ['GET', '/orders/1/total', 200, { units: 3, subtotal: 3325, shipping: 499, total: 3824 }], ['GET', '/orders/3/total', 200, { units: 5, subtotal: 7425, shipping: 0, total: 7425 }], ['GET', '/orders/99/total', 404, e('order not found')]);
f('orders', 'createOrder', 'POST', '/orders', 'Place an order', "Body `{ customerId, items: [{ productId, qty }] }`. Creates an order with the next free id, today's date as `YYYY-MM-DD` and status `pending`, takes the quantities out of stock, and returns it with 201. Checks in this order: unknown customer: 404 `customer not found`; `items` missing or empty, or a `qty` that is not a whole number above 0: 400 `items are invalid`; unknown product: 404 `product not found`; more than is in stock: 409 `not enough stock`. A refused order changes nothing.",
  ['POST', '/orders', { customerId: 2, items: [{ productId: 1, qty: 3 }] }, 201, b => b.id === 9 && b.status === 'pending' && b.customerId === 2 && /^\d{4}-\d\d-\d\d$/.test(b.date) && b.items[0].qty === 3], ['GET', '/products/1', 200, b => b.stock === 27], ['POST', '/orders', { customerId: 2, items: [{ productId: 1, qty: 1 }, { productId: 4, qty: 9 }] }, 409, e('not enough stock')], ['GET', '/products/1', 200, b => b.stock === 27], ['POST', '/orders', { customerId: 77, items: [] }, 404, e('customer not found')], ['POST', '/orders', { customerId: 2, items: [] }, 400, e('items are invalid')]);
f('orders', 'cancelOrder', 'POST', '/orders/:id/cancel', 'Cancel an order and put the stock back', "Only a `pending` or `paid` order can be cancelled; otherwise 409 `order cannot be cancelled`. Sets the status to `cancelled`, puts the quantities back in stock and returns the order. " + N + '`order not found`.',
  ['POST', '/orders/3/cancel', {}, 200, b => b.status === 'cancelled'], ['GET', '/products/7', 200, b => b.stock === 39], ['POST', '/orders/1/cancel', {}, 409, e('order cannot be cancelled')], ['POST', '/orders/99/cancel', {}, 404, e('order not found')]);
f('orders', 'shipOrder', 'POST', '/orders/:id/ship', 'Mark a paid order as shipped', "Body `{ carrier }`. Checks in this order: " + 'unknown order: 404 `order not found`; `carrier` missing or empty: 400 `carrier is required`; status is not `paid`: 409 `order is not paid`. Sets the status to `shipped`, stores `carrier`, and stores `tracking`: the first three letters of the carrier in capitals, a dash, and the order id padded with zeros to six digits. Returns the order.',
  ['POST', '/orders/2/ship', { carrier: 'postal' }, 200, b => b.status === 'shipped' && b.tracking === 'POS-000002' && b.carrier === 'postal'], ['POST', '/orders/5/ship', { carrier: 'dhl' }, 409, e('order is not paid')], ['POST', '/orders/2/ship', {}, 400, e('carrier is required')]);
f('orders', 'filterOrders', 'GET', '/orders/filter', 'Orders by status and date', "Optional queries `status`, `from` and `to` (dates, both included). Returns the orders that match all of those given, oldest first, then lowest id. A `status` other than pending, paid, shipped or cancelled: 400 `unknown status`.",
  ['GET', '/orders/filter?status=paid', 200, b => b.map(o => o.id).join() === '2,3,8'], ['GET', '/orders/filter?from=2026-02-02&to=2026-02-14', 200, b => b.map(o => o.id).join() === '3,4,5'], ['GET', '/orders/filter?status=lost', 400, e('unknown status')]);
f('orders', 'orderInvoice', 'GET', '/orders/:id/invoice', 'Invoice as plain text', "Returns `text/plain`: one line per item such as `2 x Mug @ 12.00 = 24.00`, then `Total 33.25` as the last line, without shipping. " + N + '`order not found` (as JSON).',
  ['GET', '/orders/1/invoice', 200, b => typeof b === 'string' && b.trim() === '2 x Mug @ 12.00 = 24.00\n1 x Green tea @ 9.25 = 9.25\nTotal 33.25'], ['GET', '/orders/99/invoice', 404, e('order not found')]);

f('customers', 'customerOrders', 'GET', '/customers/:id/orders', "A customer's orders", "Returns the customer's orders, newest first, as `[{ id, date, status, total }]`. `total` is the items' cost without shipping. " + N + '`customer not found`.',
  ['GET', '/customers/1/orders', 200, [{ id: 7, date: '2026-03-08', status: 'pending', total: 7950 }, { id: 3, date: '2026-02-02', status: 'paid', total: 7425 }, { id: 1, date: '2026-01-05', status: 'shipped', total: 3325 }]], ['GET', '/customers/99/orders', 404, e('customer not found')]);
f('customers', 'customerFavourites', 'GET', '/customers/:id/favourites', 'The three products a customer buys most', "Adds up the quantities in the customer's orders that are not cancelled. Returns up to three as `[{ productId, name, qty }]`, highest quantity first, then lowest product id. " + N + '`customer not found`.',
  ['GET', '/customers/1/favourites', 200, [{ productId: 7, name: 'Green tea', qty: 4 }, { productId: 1, name: 'Mug', qty: 3 }, { productId: 2, name: 'Teapot', qty: 1 }]], ['GET', '/customers/99/favourites', 404, e('customer not found')]);
f('customers', 'changePoints', 'POST', '/customers/:id/points', 'Add or take loyalty points', "Body `{ delta }`, which may be negative. Changes the points and returns `{ id, points }`. If `delta` is not a whole number or is 0: 400 `delta must be a whole number other than 0`. If the points would drop below 0: 409 `not enough points`. " + N + '`customer not found`.',
  ['POST', '/customers/3/points', { delta: -40 }, 200, { id: 3, points: 5 }], ['POST', '/customers/3/points', { delta: -40 }, 409, e('not enough points')], ['POST', '/customers/3/points', { delta: 0 }, 400, e('delta must be a whole number other than 0')], ['POST', '/customers/99/points', { delta: 1 }, 404, e('customer not found')]);
f('customers', 'updateCustomer', 'PATCH', '/customers/:id', "Change a customer's details", "Body with any of `name`, `email`, `city`. Returns the customer. Any other field: 400 `unknown field: <field>`. An `email` without `@`: 400 `email is invalid`. An `email` another customer has: 409 `email is taken`. " + N + '`customer not found`. A refused change changes nothing.',
  ['PATCH', '/customers/2', { city: 'Accra' }, 200, b => b.city === 'Accra' && b.name === 'Bo'], ['PATCH', '/customers/2', { points: 5 }, 400, e('unknown field: points')], ['PATCH', '/customers/2', { email: 'nope' }, 400, e('email is invalid')], ['PATCH', '/customers/2', { email: 'ada@shop.test' }, 409, e('email is taken')], ['PATCH', '/customers/99', { city: 'x' }, 404, e('customer not found')]);
f('customers', 'mergeCustomers', 'POST', '/customers/merge', 'Merge two customer accounts', "Body `{ from, into }`, two customer ids. Moves the orders of `from` to `into`, adds the points of `from` to `into`, deletes `from`, and returns `into`. The same id twice: 400 `cannot merge a customer into itself`. Either one unknown: 404 `customer not found`.",
  ['POST', '/customers/merge', { from: 3, into: 1 }, 200, b => b.id === 1 && b.points === 165], ['GET', '/customers/3', 404, e('customer not found')], ['GET', '/orders/6', 200, b => b.customerId === 1], ['POST', '/customers/merge', { from: 1, into: 1 }, 400, e('cannot merge a customer into itself')], ['POST', '/customers/merge', { from: 1, into: 99 }, 404, e('customer not found')]);
f('customers', 'customersByCity', 'GET', '/customers/by-city', 'Customers grouped by city', "Returns `[{ city, customers }]` sorted by city; `customers` is the list of names in that city, sorted.",
  ['GET', '/customers/by-city', 200, [{ city: 'Lagos', customers: ['Bo', 'Eli'] }, { city: 'Lima', customers: ['Dee'] }, { city: 'Oslo', customers: ['Ada', 'Cy, Jr'] }]]);

f('reports', 'revenue', 'GET', '/reports/revenue', 'Revenue per month or day', "Query `by`, `month` (if not given) or `day`; anything else: 400 `by must be month or day`. Returns `[{ period, orders, revenue }]`, oldest first, over the orders that are not cancelled. `period` is `YYYY-MM` or `YYYY-MM-DD`, `orders` how many, `revenue` the items' cost without shipping. Leave out periods without orders.",
  ['GET', '/reports/revenue', 200, [{ period: '2026-01', orders: 2, revenue: 8324 }, { period: '2026-02', orders: 2, revenue: 14424 }, { period: '2026-03', orders: 3, revenue: 14070 }]], ['GET', '/reports/revenue?by=day', 200, b => b.length === 6 && b[5].period === '2026-03-08' && b[5].orders === 2 && b[5].revenue === 10075], ['GET', '/reports/revenue?by=year', 400, e('by must be month or day')]);
f('reports', 'topProducts', 'GET', '/reports/top-products', 'Products that earn the most', "Query `limit`, 3 if not given; if it is not a whole number from 1 to 20: 400 `limit must be from 1 to 20`. Over the orders that are not cancelled, returns `[{ productId, name, revenue }]`, highest revenue first, then lowest id. Leave out products that earned nothing.",
  ['GET', '/reports/top-products', 200, [{ productId: 5, name: 'Candle', revenue: 7750 }, { productId: 6, name: 'Blanket', revenue: 6400 }, { productId: 4, name: 'Desk lamp', revenue: 4999 }]], ['GET', '/reports/top-products?limit=20', 200, b => b.length === 7], ['GET', '/reports/top-products?limit=0', 400, e('limit must be from 1 to 20')]);
f('reports', 'inventoryValue', 'GET', '/reports/inventory-value', 'What the stock is worth', "Returns `{ total, categories: [{ category, value }] }`. Value is price times stock. Highest value first, then by category name.",
  ['GET', '/reports/inventory-value', 200, { total: 190543, categories: [{ category: 'kitchen', value: 83100 }, { category: 'office', value: 53943 }, { category: 'home', value: 53500 }] }]);
f('reports', 'topCustomers', 'GET', '/reports/top-customers', 'Customers by what they spent', "Returns `[{ customerId, name, orders, spent }]` for every customer with at least one order that is not cancelled. `orders` and `spent` (without shipping) leave out cancelled orders. Highest spent first, then lowest id.",
  ['GET', '/reports/top-customers', 200, [{ customerId: 1, name: 'Ada', orders: 3, spent: 18700 }, { customerId: 4, name: 'Dee', orders: 2, spent: 9124 }, { customerId: 2, name: 'Bo', orders: 1, spent: 4999 }, { customerId: 3, name: 'Cy, Jr', orders: 1, spent: 3995 }]]);
f('reports', 'ordersCsv', 'GET', '/reports/orders.csv', 'All orders as CSV', "Returns `text/csv` with the header `id,date,customer,status,total` and one line per order in id order. `customer` is the name, in double quotes only if it contains a comma or a double quote (double quotes inside are doubled). `total` is in cents, without shipping.",
  ['GET', '/reports/orders.csv', 200, b => { const l = String(b).trim().split(/\r?\n/); return l.length === 9 && l[0] === 'id,date,customer,status,total' && l[1] === '1,2026-01-05,Ada,shipped,3325' && l[4] === '4,2026-02-02,"Cy, Jr",cancelled,12800' }]);
f('reports', 'boughtTogether', 'GET', '/reports/bought-together', 'Products often bought with another', "Query `product`, an id; if it is missing or not a number: 400 `product is required`; if it does not exist: 404 `product not found`. Over the orders that are not cancelled, returns the other products in orders with that product as `[{ productId, name, orders }]`. `orders` is in how many orders; highest first, then lowest id.",
  ['GET', '/reports/bought-together?product=1', 200, [{ productId: 7, name: 'Green tea', orders: 3 }, { productId: 2, name: 'Teapot', orders: 1 }]], ['GET', '/reports/bought-together', 400, e('product is required')], ['GET', '/reports/bought-together?product=99', 404, e('product not found')]);

const spec = x => `\`${x.method} ${x.url}\`: ${x.title}. ${x.rules}
  Handler \`${x.fn}\` in \`src/${x.area}.js\`, route in \`src/routes.js\`, tests in \`test/${x.area}.test.js\`, the row \`| \`${x.method} ${x.url}\` | ${x.title} |\` at the end of the table in \`docs/api.md\`, and the line \`- Add \`${x.method} ${x.url}\`\` at the end of the list in \`CHANGELOG.md\`.`;
const how = 'Read README.md first. Write at least two tests per endpoint and name the endpoint in the test names. Run `npm test` and `npx prettier --write` on the files you changed before you finish.';
const rules = `${how} Do only this endpoint. Other agents may be adding other endpoints to the same files at the same time: leave their work alone, and do not revert, restore, check out or commit anything. If an edit is refused, read the file again and retry. If a test of somebody else's endpoint fails, ignore it. Reply with one short line when done.`;
const whole = () => `Add these ${F.length} endpoints to the shop API in the current directory. ${how} Do all of it yourself, without launching other agents. Do not commit anything. Work until all ${F.length} are finished, then reply with one short line.\n\n${F.map((x, i) => `${i + 1}. ${spec(x)}`).join('\n\n')}`;
const FILES = ['src/products.js', 'src/orders.js', 'src/customers.js', 'src/reports.js', 'src/routes.js', 'test/products.test.js', 'test/orders.test.js', 'test/customers.test.js', 'test/reports.test.js', 'docs/api.md', 'CHANGELOG.md'];
const esc = s => s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const marks = () => F.flatMap((x, i) => [[`src/${x.area}.js`, `\\b${x.fn}\\b`], ['src/routes.js', `\\.${x.fn}\\b`], [`test/${x.area}.test.js`, esc(`${x.method} ${x.url}`) + "(?![\\w/-])"], ['docs/api.md', esc(`\`${x.method} ${x.url}\``)], ['CHANGELOG.md', esc(`\`${x.method} ${x.url}\``)]].map(([file, needle]) => ({ file, needle, job: i, label: `${x.method} ${x.url}` })));

const check = async dir => {
  const { isDeepStrictEqual } = require('util'), out = [], per = { works: 0, tests: 0, docs: 0, changelog: 0 };
  const rd = p => { try { return fs.readFileSync(path.join(dir, p), 'utf8') } catch { return '' } };
  let app = null; try { app = require(path.resolve(dir, 'src/app.js')) } catch (x) { out.push('WOULD NOT START: ' + String(x.message).split('\n')[0]) }
  for (const x of F) {
    const name = `${x.method} ${x.url}`; let why = app ? '' : 'project will not start';
    if (app) {
      const srv = app.createApp().listen(0); await new Promise(r => srv.once('listening', r));
      for (const c of x.cases) {
        const [method, url, ...rest] = c, body = rest.length === 3 ? rest.shift() : undefined, [status, want] = rest;
        const r = await fetch(`http://localhost:${srv.address().port}${url}`, { method, headers: body && { 'content-type': 'application/json' }, body: body && JSON.stringify(body) });
        const text = await r.text(); let got = text; if ((r.headers.get('content-type') || '').includes('json')) try { got = JSON.parse(text) } catch { }
        let ok = r.status === status; try { ok = ok && (typeof want === 'function' ? want(got) : isDeepStrictEqual(got, want)) } catch { ok = false }
        if (!ok) { why = `${method} ${url} gave ${r.status} ${text.slice(0, 160)}`; break }
      }
      srv.close(); srv.closeAllConnections();
    }
    why ? out.push(`${name}: ${why}`) : per.works++;
    const n = (p, re) => (rd(p).match(new RegExp(re, 'gm')) || []).length, tick = esc(`\`${name}\``);
    const t = n(`test/${x.area}.test.js`, `^\\s*(test|it|describe)\\(\\s*['"\`]${esc(name)}(?![\\w/-])`) || n(`test/${x.area}.test.js`, esc(name) + '(?![\\w/-])'); t ? per.tests++ : out.push(`${name}: no tests`);
    const d = n('docs/api.md', `^\\| ${tick} +\\|`); d === 1 ? per.docs++ : out.push(`${name}: ${d} rows in docs/api.md`);
    const l = n('CHANGELOG.md', `^[-*] Add ${tick}`); l === 1 ? per.changelog++ : out.push(`${name}: ${l} lines in CHANGELOG.md`);
  }
  const marked = FILES.filter(p => /^(<{7}|>{7}|={7})/m.test(rd(p)));
  const t = cp.spawnSync('node', ['--test', '--test-reporter=tap'], { cwd: dir, encoding: 'utf8', timeout: 60000 }), k = w => +(new RegExp(`^# ${w} (\\d+)`, 'm').exec(t.stdout) || [0, 0])[1];
  console.log(`   pieces of work kept ${Object.values(per).reduce((a, b) => a + b)}/${F.length * 4}  ${Object.entries(per).map(([a, b]) => `${a} ${b}/${F.length}`).join('  ')}`);
  console.log(`   conflict markers: ${marked.join(' ') || 'none'}   tests ${k('pass')}/${k('tests')} failing ${k('fail')}`);
  out.forEach(o => console.log('   MISSING ' + o));
};
const [cmd, a] = process.argv.slice(2);
if (cmd === 'whole') console.log(whole());
if (cmd === 'one') console.log(`Add one endpoint to the shop API in the current directory.\n\n${spec(F[a])}\n\n${rules}`);
if (cmd === 'jobs') console.log(JSON.stringify({ agents: F.length, files: FILES, marks: marks() }));
if (cmd === 'check') check(a).then(() => process.exit(0));
