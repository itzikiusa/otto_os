// Asks Nest for its OpenAPI document and for the routes of the HTTP adapter's router.
const { writeFileSync } = require('node:fs');
const { createApp, describe } = require('./dist/bootstrap');

(async () => {
  const app = await createApp();
  await app.init();
  const doc = describe(app);
  const operations = [];
  const { openApiPaths, httpCall, observe } = await import('./truth_tool.mjs');
  for (const layer of app.getHttpAdapter().getInstance().router.stack) {
    if (!layer.route) continue;
    const named = Object.keys(layer.route.methods);
    const methods = named.length > 25 || named.includes('_all') ? ['ANY'] : named.map((m) => m.toUpperCase());
    for (const p of [layer.route.path].flat()) for (const method of methods) for (const one of openApiPaths(p)) operations.push({ method, raw_path: p, ...one });
  }
  const server = await app.listen(0, '127.0.0.1');
  const call = httpCall(server.address().port);
  for (const op of operations) {
    op.status_without_login = (await call(op, false)).status;
    op.status_with_login = (await call(op, true)).status;
    // Nest also registers a pass-through for paths left out of the global prefix; it answers nothing itself.
    if (op.method === 'ANY') op.passThrough = (await call({ ...op, method: 'POST' }, true)).status === 404;
  }
  operations.splice(0, operations.length, ...operations.filter((o) => !o.passThrough));
  operations.forEach((o) => delete o.passThrough);
  const clean = Object.fromEntries(Object.entries(doc.paths).map(([p, item]) => [p.replace(/\*(\w+)/, '{$1}').replace(/\{\{(\w+)\}\}/, '{$1}'), item]));
  writeFileSync('observed.json', JSON.stringify({ operations: operations.filter((o) => !o.path.includes('/from-env')) }));
  await observe('observed.json');
  writeFileSync('openapi.json', JSON.stringify({ ...doc, paths: clean }));
  writeFileSync('extra.json', JSON.stringify({ operations, runtime_only: operations.filter((o) => o.path.includes('/from-env')) }));
  process.exit(0);
})();
