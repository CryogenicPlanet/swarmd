const { createApp } = require('../src/app');

// Starts a fresh app for one test: const call = await start(t);
// const { status, body } = await call('POST', '/path', { some: 'json' });
exports.start = async (t) => {
  const server = createApp().listen(0);
  await new Promise((resolve) => server.once('listening', resolve));
  t.after(() => server.close());
  return async (method, path, json) => {
    const res = await fetch(
      `http://localhost:${server.address().port}${path}`,
      {
        method,
        headers: json && { 'content-type': 'application/json' },
        body: json && JSON.stringify(json),
      },
    );
    const text = await res.text();
    const isJson = res.headers.get('content-type')?.includes('json');
    return { status: res.status, body: isJson ? JSON.parse(text) : text };
  };
};
