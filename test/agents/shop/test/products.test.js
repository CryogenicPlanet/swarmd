const test = require('node:test');
const assert = require('node:assert/strict');
const { start } = require('./help');

test('GET /products/:id', async (t) => {
  const call = await start(t);
  const { status, body } = await call('GET', '/products/1');
  assert.equal(status, 200);
  assert.equal(body.name, 'Mug');
});
