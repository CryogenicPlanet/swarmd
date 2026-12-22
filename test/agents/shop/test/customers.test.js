const test = require('node:test');
const assert = require('node:assert/strict');
const { start } = require('./help');

test('GET /customers/:id', async (t) => {
  const call = await start(t);
  const { status, body } = await call('GET', '/customers/1');
  assert.equal(status, 200);
  assert.equal(body.name, 'Ada');
});
