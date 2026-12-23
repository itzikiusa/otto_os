// app.routes of the running application and the document of its OpenAPI plugin.
import { httpCall, openApiPaths, writeTruth } from './truth_tool.mjs';
import { readFileSync } from 'node:fs';

process.env.PORT = '0';
const { app } = await import('./src/index.ts');
const port = app.server.port;
const { version } = JSON.parse(readFileSync('node_modules/elysia/package.json'));
// A number may also come as text; the document spells that out as a choice of two.
const number = (k, v) => (v?.anyOf?.length === 2 && v.anyOf[0].type === 'string' && ['integer', 'number'].includes(v.anyOf[1].type) ? { ...v, anyOf: undefined, ...v.anyOf[1] } : v);
const document = JSON.parse(await (await fetch(`http://127.0.0.1:${port}/openapi/json`)).text(), number);
const contents = (c = {}) => Object.fromEntries(Object.entries(c).map(([m, v]) => [m, v.schema]));
const declared = {};
for (const [path, item] of Object.entries(document.paths))
  for (const [method, op] of Object.entries(item)) {
    declared[`${method.toUpperCase()} ${path}`] = {
      ...(op.parameters?.length ? { parameters: op.parameters.map((p) => ({ name: p.name, in: p.in, required: !!p.required && p.schema?.default === undefined, schema: p.schema })) } : {}),
      ...(op.requestBody ? { request_schema: { required: !!op.requestBody.required, content: contents(op.requestBody.content) } } : {}),
      ...(op.responses && Object.keys(op.responses).length ? { responses: Object.fromEntries(Object.entries(op.responses).map(([s, r]) => [s, contents(r.content)])) } : {}),
      ...(op.summary ? { summary: op.summary } : {}), ...(op.tags ? { tags: op.tags } : {}),
    };
  }
// The document offers every body type for t.File(), which takes nothing but a file: such a body comes as multipart only.
for (const [key, op] of Object.entries(declared)) {
  const content = op.request_schema?.content ?? {};
  const file = Object.entries(content['multipart/form-data']?.properties ?? {}).find(([, p]) => p.format === 'binary')?.[0];
  if (!file) continue;
  const [method, path] = key.split(' ');
  for (const [type, body] of [['application/json', JSON.stringify({ [file]: 'text' })], ['application/json', JSON.stringify({ [file]: {} })], ['application/x-www-form-urlencoded', `${file}=text`]]) {
    const { status } = await fetch(`http://127.0.0.1:${port}${path.replace(/\{\w+\}/g, '7')}`, { method, body, headers: { 'content-type': type } });
    if (status !== 422) throw new Error(`${key} takes ${type}: ${status}`);
    delete content[type];
  }
}
const ops = app.routes.flatMap((r) => {
  const method = r.method === 'ALL' ? 'ANY' : r.method === 'WS' ? 'GET' : r.method;
  const kind = r.path.startsWith('/openapi') ? 'implicit' : r.method === 'WS' ? 'websocket' : r.path === '/public' ? 'implicit' /* the index file of the folder */ : r.path.startsWith('/public') ? 'static' : r.path.startsWith('/legacy') ? 'implicit' : undefined;
  return openApiPaths(r.path).map((one) => {
    const more = declared[`${method} ${one.path}`] ?? {};
    return { method, raw_path: r.path, ...one, ...(kind ? { kind } : {}), ...more, parameters: [...one.parameters.map((p) => ({ ...p, ...more.parameters?.find((q) => q.in === 'path' && q.name === p.name) })), ...(more.parameters ?? []).filter((p) => p.in !== 'path')] };
  });
});
for (const r of app.mounted ?? []) ops.push(r);
await writeTruth({ framework: 'Elysia', version, how: 'app.routes of the running application and the document of its OpenAPI plugin; every route called over HTTP', ops, call: httpCall(port), components: document.components?.schemas ?? {} });
process.exit(0);
