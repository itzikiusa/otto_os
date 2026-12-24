// Asks Nest for its OpenAPI document and for the routes of the HTTP adapter's router.
const { readFileSync, writeFileSync } = require('node:fs');
const { createApp, describe } = require('./dist/bootstrap');

/**
 * The document comes from reflection, which knows the constructor of a type and nothing of validators, pipes and
 * question marks. Where the program differs from it, the program counts; every change is proven by a call.
 */
async function correct(doc, port) {
  const send = async (method, path, json) => {
    const headers = { authorization: 'Bearer letmein', 'x-api-key': 'letmein', connection: 'close', ...(json ? { 'content-type': 'application/json' } : {}) };
    const answer = await fetch(`http://127.0.0.1:${port}${path}`, { method, headers, body: json && JSON.stringify(json) });
    return { ok: answer.ok, text: await answer.text() };
  };
  const proven = (what, yes) => {
    if (!yes) throw new Error(`not proven: ${what}`);
  };
  const parameter = (path, name) => doc.paths[path].get.parameters.find((p) => p.name === name);
  /** 2 is taken, 1.5 and a word are refused. */
  const whole = async (what, call) => proven(`${what} is a whole number`, (await call(2)).ok && !(await call(1.5)).ok && !(await call('abc')).ok);

  // @IsInt() on a field, below @ValidateNested()
  const ship = (length, more) => ({ name: 'Aurora', kind: 'ferry', dimensions: { length, beam: 1.5 }, ...more });
  for (const [method, path] of [['POST', '/api/v1/ships'], ['PUT', '/api/v1/ships/7'], ['PATCH', '/api/v1/ships/7']])
    await whole(`length of ${method}`, (v) => send(method, path, ship(v)));
  doc.components.schemas.DimensionsDto.properties.length.type = 'integer';
  // ParseIntPipe
  for (const version of ['v1', 'v2']) {
    await whole(`shipId of ${version}`, (v) => send('GET', `/api/${version}/ships/${v}`));
    parameter(`/api/${version}/ships/{shipId}`, 'shipId').schema.type = 'integer';
  }
  // "page = 1" has no written type, which reflection calls Object
  await whole('page', (v) => send('GET', `/api/v1/ships?page=${v}`));
  parameter('/api/v1/ships', 'page').schema.type = 'integer';
  // "sort?: string"; the library calls every @Query('name') required
  proven('sort may be missing', (await send('GET', '/api/v1/ships')).ok);
  parameter('/api/v1/ships', 'sort').required = false;

  // The answer is stated as ShipDto, which has no flags. They come back only because the whole body is handed on, as
  // any other field does, so the statement counts.
  const stated = doc.components.schemas.ShipDto.properties;
  const file = JSON.parse(readFileSync('observed.json'));
  const { properties } = file.operations.find((o) => o.method === 'POST' && o.path === '/api/v1/ships').observed.responses[201]['application/json'];
  proven('any field of the body comes back', JSON.parse((await send('POST', '/api/v1/ships', ship(2, { made_up_7: 'x' }))).text).made_up_7 === 'x');
  proven('only flags is not stated', Object.keys(properties).filter((name) => !stated[name]).join() === 'flags');
  delete properties.flags;
  writeFileSync('observed.json', JSON.stringify(file));
  return 'POST /api/v1/ships, answer 201: "flags" is sent beside the declared type. The method states ShipDto, which leaves the field out, and hands on the whole body, so the field comes back when it was sent. The declared type counts; the field is left out of "observed" for this route only.';
}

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
  const notes = await correct(doc, server.address().port);
  writeFileSync('openapi.json', JSON.stringify({ ...doc, paths: clean }));
  writeFileSync('extra.json', JSON.stringify({ notes, operations, runtime_only: operations.filter((o) => o.path.includes('/from-env')) }));
  process.exit(0);
})();
