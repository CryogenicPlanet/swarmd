const express = require('express');
const { createStore } = require('./store');
const routes = require('./routes');

exports.createApp = () => {
  const app = express();
  app.locals.store = createStore();
  app.use(express.json());
  for (const [method, path, handler] of routes) app[method](path, handler);
  app.use((req, res) => res.status(404).json({ error: 'no such route' }));
  return app;
};
