// The handlers that Nitro was built from, every address then called on the built server.
import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import http from 'node:http';
import { createServer } from 'node:net';

import { httpCall, param, writeTruth } from './truth_tool.mjs';

const json = (f) => JSON.parse(readFileSync(f));
const { handlers, rules } = json('handlers.json');
const port = await new Promise((done) => {
  const s = createServer().listen(0, '127.0.0.1', () => {
    const { port } = s.address();
    s.close(() => done(port));
  });
});
const server = spawn('node', ['.output/server/index.mjs'], { stdio: 'inherit', env: { ...process.env, PORT: String(port), HOST: '127.0.0.1' } });
process.on('exit', () => server.kill());
for (let i = 0; ; i++) {
  if (await fetch(`http://127.0.0.1:${port}/api/health`).then((r) => r.ok, () => false)) break;
  if (i > 100) throw new Error('no server');
  await new Promise((r) => setTimeout(r, 200));
}
const METHODS = ['GET', 'HEAD', 'POST', 'PUT', 'DELETE', 'PATCH', 'OPTIONS'];
const ask = (method, path) => new Promise((done, fail) => {
  const headers = { 'x-api-key': 'letmein', authorization: 'Bearer letmein', connection: 'close' };
  http.request({ host: '127.0.0.1', port, method, path: path.replace(/\{\w+\}/g, '7'), headers }, (r) => (r.resume(), done(r.statusCode))).on('error', fail).end();
});
async function methods(path) {
  const yes = [];
  for (const m of METHODS) if (![404, 405].includes(await ask(m, path))) yes.push(m);
  return yes.length === METHODS.length ? ['ANY'] : yes;
}
/** ":id", "**:rest" and "**". */
function plain(route) {
  const parameters = [];
  const path = route.replace(/\*\*:(\w+)|\*\*|:(\w+)/g, (m, rest, one) => {
    const p = param(rest ?? one ?? 'path', one ? {} : { wildcard: true, ...(rest ? {} : { unnamed: true }) });
    parameters.push(p);
    return `{${p.name}}`;
  });
  return { path, parameters };
}
const document = await fetch(`http://127.0.0.1:${port}/_openapi.json`).then((r) => r.json());
/** What defineRouteMeta says, from the document of the running server. */
function declared(method, path) {
  const op = document.paths[path]?.[method.toLowerCase()];
  if (!op?.requestBody) return {};
  const contents = (c = {}) => Object.fromEntries(Object.entries(c).map(([m, v]) => [m, v.schema]));
  return {
    summary: op.summary, tags: op.tags,
    parameters: op.parameters.map((p) => ({ name: p.name, in: p.in, required: !!p.required, schema: p.schema })),
    request_schema: { required: !!op.requestBody.required, content: contents(op.requestBody.content) },
    responses: Object.fromEntries(Object.entries(op.responses).map(([s, r]) => [s, contents(r.content)])),
  };
}
const ops = [];
for (const h of handlers) {
  if (h.middleware || !h.route) continue;
  const one = plain(h.route);
  const own = !/\/server\//.test(h.handler) || h.handler.includes('node_modules');
  const elsewhere = [h.env].flat().includes('dev'); // answers in "nuxt dev" only
  if (elsewhere && ![404, 405].includes(await ask('GET', one.path))) throw new Error(h.route);
  const kind = own || elsewhere ? 'implicit' : h.handler.includes('/radio/[...]') ? 'implicit' : undefined; // a router of its own, see below
  for (const method of h.method ? [h.method.toUpperCase()] : own ? ['GET'] : kind ? ['ANY'] : await methods(one.path))
    ops.push({ method, raw_path: h.route, ...one, ...(kind ? { kind } : method === 'HEAD' && !h.method ? { kind: 'implicit' } : {}), ...declared(method, one.path) });
}
for (const [route, rule] of Object.entries(rules)) if (rule.redirect || rule.proxy) ops.push({ method: 'ANY', kind: 'implicit', raw_path: route, ...plain(route) });
// The router inside server/api/radio/[...].ts cannot be listed: each address was read off and is called here.
for (const [method, route] of [['GET', '/api/radio/test'], ['POST', '/api/radio/:station/play']]) {
  const one = plain(route);
  if (await ask(method, one.path) !== 200) throw new Error(route);
  ops.push({ method, raw_path: route, ...one });
}
await writeTruth({ framework: 'Nuxt (Nitro)', version: json('node_modules/nuxt/package.json').version + ' (' + json('node_modules/nitropack/package.json').version + ')',
  how: 'the handlers that Nitro was built from, then every address called with every method on the built server', ops, call: httpCall(port) });
server.kill();
process.exit(0);
