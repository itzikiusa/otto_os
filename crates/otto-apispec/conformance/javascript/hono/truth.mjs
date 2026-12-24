// app.routes lists every handler and middleware with its path; the OpenAPI routes bring their document.
import { readFileSync } from 'node:fs';

import { serve } from '@hono/node-server';

import { httpCall, openApiPaths, writeTruth } from './truth_tool.mjs';

const version = JSON.parse(readFileSync('node_modules/hono/package.json')).version;
const { default: app, screens } = await import('./src/index.ts');

const document = screens.getOpenAPI31Document({ openapi: '3.1.0', info: { title: 'Screens', version: '1' } });
const declared = {};
for (const [path, item] of Object.entries(document.paths))
  for (const [method, op] of Object.entries(item)) {
    const contents = (c = {}) => Object.fromEntries(Object.entries(c).map(([m, v]) => [m, v.schema]));
    declared[`${method.toUpperCase()} /screens${path === '/' ? '' : path}`] = {
      parameters: (op.parameters ?? []).map((p) => ({ name: p.name, in: p.in, required: p.in === 'path' || !!p.required, schema: p.schema })),
      ...(op.requestBody ? { request_schema: { required: !!op.requestBody.required, content: contents(op.requestBody.content) } } : {}),
      responses: Object.fromEntries(Object.entries(op.responses).map(([s, r]) => [s, contents(r.content)])),
      ...(op.summary ? { summary: op.summary } : {}), ...(op.tags ? { tags: op.tags } : {}),
      ...(op.security ? { auth: { required: true, any_of: op.security } } : {}),
    };
  }

/** A handler answers, middleware has two or more parameters and calls the next one. */
const middleware = new Set(['/*', '/admin/*', '/api/v1/films/:id/*']);
const last = new Map();
for (const r of app.routes) last.set(`${r.method} ${r.path}`, r);
const ops = [...last.values()].filter((r) => !(r.method === 'ALL' && middleware.has(r.path))).flatMap((r) => {
  const method = r.method === 'ALL' ? 'ANY' : r.method;
  if (r.path === '/assets/*') return [{ method: 'GET', kind: 'static', raw_path: r.path, ...openApiPaths(r.path)[0] }];
  if (r.path === '/legacy/*') return [{ method, kind: 'implicit', raw_path: r.path, ...openApiPaths(r.path)[0] }]; // the mount point, its application is listed below
  return openApiPaths(r.path.replace(/:(\w+)\{.*?\}(?=\/|$)/g, ':$1')).map((one) => ({ method, raw_path: r.path, ...one, ...(r.path === '/live' ? { kind: 'websocket' } : {}), ...declared[`${method} ${one.path}`] }));
});
for (const r of (await import('./src/legacy.ts')).default.routes) ops.push({ method: r.method, raw_path: '/legacy' + r.path, ...openApiPaths('/legacy' + r.path)[0] });
const server = serve({ fetch: app.fetch, port: 0, hostname: '127.0.0.1' }, async (info) => {
  await writeTruth({ framework: 'Hono', version, how: 'app.routes of the running application (with the OpenAPI document of the routes that declare one); every route called over HTTP', ops, call: httpCall(info.port), components: document.components?.schemas ?? {} });
  server.close();
  process.exit(0);
});
