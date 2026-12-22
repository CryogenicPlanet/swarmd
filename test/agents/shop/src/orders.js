const { findOrder } = require('./store');

exports.getOrder = (req, res) => {
  const order = findOrder(req.app.locals.store, req.params.id);
  if (!order) return res.status(404).json({ error: 'order not found' });
  res.json(order);
};
