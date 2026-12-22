const fs = require('node:fs');
const path = require('node:path');

// A fresh copy of the example data, so tests never share state.
exports.createStore = () =>
  JSON.parse(fs.readFileSync(path.join(__dirname, 'data.json'), 'utf8'));

exports.findProduct = (store, id) =>
  store.products.find((p) => p.id === Number(id));

exports.findOrder = (store, id) =>
  store.orders.find((o) => o.id === Number(id));

exports.findCustomer = (store, id) =>
  store.customers.find((c) => c.id === Number(id));

// What the items of an order cost, in cents, without shipping.
exports.itemsTotal = (store, order) =>
  order.items.reduce(
    (sum, item) =>
      sum + exports.findProduct(store, item.productId).price * item.qty,
    0,
  );
