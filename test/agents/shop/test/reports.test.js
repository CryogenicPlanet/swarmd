const test = require('node:test');
const assert = require('node:assert/strict');
const { start } = require('./help');

test('GET /reports/stock-count', async (t) => {
  const call = await start(t);
  const { status, body } = await call('GET', '/reports/stock-count');
  assert.equal(status, 200);
  assert.equal(body.units, 149);
});
