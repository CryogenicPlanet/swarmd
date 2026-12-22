const { findProduct } = require('./store');

exports.listProducts = (req, res) => {
  res.json(req.app.locals.store.products);
};

exports.getProduct = (req, res) => {
  const product = findProduct(req.app.locals.store, req.params.id);
  if (!product) return res.status(404).json({ error: 'product not found' });
  res.json(product);
};
