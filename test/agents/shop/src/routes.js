const products = require('./products');
const orders = require('./orders');
const customers = require('./customers');
const reports = require('./reports');

// [method, path, handler]. `(\\d+)` keeps `:id` from matching words.
module.exports = [
  ['get', '/products', products.listProducts],
  ['get', '/products/:id(\\d+)', products.getProduct],

  ['get', '/orders/:id(\\d+)', orders.getOrder],

  ['get', '/customers/:id(\\d+)', customers.getCustomer],

  ['get', '/reports/stock-count', reports.stockCount],
];
