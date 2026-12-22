exports.stockCount = (req, res) => {
  const { products } = req.app.locals.store;
  res.json({ units: products.reduce((sum, p) => sum + p.stock, 0) });
};
