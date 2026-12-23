// Fastify tells an onRoute hook about every route that it adds, with its schema.
import { createRequire } from 'node:module';

import Fastify from 'fastify';

import { httpCall, writeTruth } from './truth_tool.mjs';

const { version } = createRequire(import.meta.url)('fastify/package.json');
const { buildApp } = await import('./src/app.ts');

const seen = [];
const app = await buildApp((opts) => seen.push({ ...opts }));
await app.listen({ port: 0, host: '127.0.0.1' });

const components = {};
const refs = (s) => JSON.parse(JSON.stringify(s), (k, v) => (k === '$ref' ? '#/components/schemas/' + v.replace(/#$/, '') : k === '$id' ? undefined : v));
for (const [name, schema] of Object.entries(app.getSchemas())) components[name] = refs(schema);

/** ":name", ":name(pattern)", "::" for a colon, "*" and a last ":id?" that gives two addresses. */
function plain(url) {
  if (url.endsWith('?')) return [url.slice(0, -1), url.replace(/\/:\w+\?$/, '') || '/'].map((u) => ({ ...plain(u)[0], optional: true }));
  const parameters = [];
  const add = (p) => (parameters.push({ in: 'path', required: true, ...p }), `{${p.name}}`);
  let path = '';
  for (let i = 0; i < url.length; ) {
    if (url.startsWith('::', i)) { path += ':'; i += 2; continue; }
    if (url[i] === '*') { path += add({ name: 'path', wildcard: true, unnamed: true }); i++; continue; }
    if (url[i] !== ':') { path += url[i++]; continue; }
    const name = /^\w+/.exec(url.slice(i + 1))[0];
    i += name.length + 1;
    let pattern = '';
    if (url[i] === '(') {
      for (let depth = 0; ; ) {
        depth += { '(': 1, ')': -1 }[url[i]] ?? 0;
        pattern += url[i++];
        if (!depth) break;
      }
    }
    path += add({ name, ...(pattern ? { pattern: pattern.slice(1, -1) } : {}) });
  }
  return [{ path, parameters }];
}

function declared(schema = {}) {
  const more = [];
  for (const [where, place] of [['query', schema.querystring ?? schema.query], ['header', schema.headers], ['path', schema.params]]) {
    const s = place && refs(place);
    for (const [name, one] of Object.entries(s?.properties ?? {}))
      more.push({ name, in: where, required: where === 'path' || !!s.required?.includes(name), schema: one });
  }
  const out = { more };
  if (schema.body) {
    const body = refs(schema.body);
    out.request_schema = { required: true, content: body.content ? Object.fromEntries(Object.entries(body.content).map(([m, c]) => [m, c.schema])) : { [schema.consumes?.[0] ?? 'application/json']: body } };
  }
  if (schema.response)
    out.responses = Object.fromEntries(Object.entries(refs(schema.response)).map(([status, r]) => [status.toUpperCase().replace(/XX$/, 'XX'), r.content ? Object.fromEntries(Object.entries(r.content).map(([m, c]) => [m, c.schema])) : r.type === 'null' ? {} : { 'application/json': r }]));
  for (const key of ['summary', 'tags', 'operationId', 'deprecated', 'description']) if (schema[key] !== undefined) out[key] = schema[key];
  return out;
}

const gets = new Set(seen.filter((r) => [r.method].flat().includes('GET')).map((r) => r.url));
// A plugin's "/" is added with and without the closing slash; the longer one counts as the twin.
const twin = (r) => r.url.length > 1 && r.url.endsWith('/') && seen.some((o) => o.url === r.url.slice(0, -1) && String(o.method) === String(r.method) && o.handler === r.handler);
const ops = seen.flatMap((r) => {
  let methods = [r.method].flat();
  if (methods.length > 6) methods = ['ANY'];
  return methods.flatMap((method) => plain(r.url).map((one) => {
    const { more, ...rest } = declared(r.schema);
    const parameters = [...one.parameters.map((p) => ({ ...p, ...more.find((m) => m.in === 'path' && m.name === p.name) })), ...more.filter((m) => m.in !== 'path')];
    const kind = method === 'HEAD' && gets.has(r.url) || twin(r) ? 'implicit' : r.websocket ? 'websocket' : r.url.startsWith('/public/') ? 'static' : undefined;
    const c = r.constraints ?? {};
    return { method, raw_path: r.url, ...one, parameters, ...(kind ? { kind } : {}), ...(c.host ? { host: c.host } : {}), ...(c.version ? { headers: { 'accept-version': c.version } } : c.region ? { headers: { 'x-region': c.region } } : {}), ...rest };
  }));
});
await writeTruth({ framework: 'Fastify', version, how: 'the onRoute hook of the running application with the schemas of the routes; every route called', ops, call: httpCall(app.server.address().port), components });
await app.close();
process.exit(0);
