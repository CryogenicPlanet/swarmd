const { findCustomer } = require('./store');

exports.getCustomer = (req, res) => {
  const customer = findCustomer(req.app.locals.store, req.params.id);
  if (!customer) return res.status(404).json({ error: 'customer not found' });
  res.json(customer);
};
