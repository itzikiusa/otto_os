// The manifest of the built server names every route; its endpoints are asked for what they export.
import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { resolve } from 'node:path';

import { httpCall, writeTruth } from './truth_tool.mjs';

const out = resolve('.svelte-kit/output/server');
const { manifest } = await import(out + '/manifest-full.js').catch(() => import(out + '/manifest.js'));
const { version } = JSON.parse(readFileSync('node_modules/@sveltejs/kit/package.json'));
const BASE = '/coop';
const METHODS = ['GET', 'HEAD', 'POST', 'PUT', 'PATCH', 'DELETE', 'OPTIONS', 'QUERY'];

function forms(id) {
  const maybe = /\/\[\[(\w+)(=\w+)?\]\]/.exec(id);
  if (maybe) return [id.replace(maybe[0], `/[${maybe[1]}]`), id.replace(maybe[0], '') || '/'].flatMap(forms).map((o) => ({ ...o, optional: true }));
  const parameters = [];
  const path = id
    .replace(/\/\([^)]*\)/g, '')
    .replace(/\[x\+([0-9a-f]{2})\]|\[u\+([0-9a-f]{4,6})\]/g, (m, a, b) => String.fromCodePoint(parseInt(a ?? b, 16)))
    .replace(/\[(\.\.\.)?(\w+)(?:=(\w+))?\]/g, (m, rest, name, matcher) => (parameters.push({ name, in: 'path', required: true, ...(rest ? { wildcard: true } : {}), ...(matcher ? { pattern: matcher } : {}) }), `{${name}}`));
  return [{ path: path || '/', parameters }];
}
const ops = [];
if (!(manifest.routes ?? manifest._?.routes)) throw new Error('manifest: ' + Object.keys(manifest) + ' ' + String(manifest).slice(0, 300));
for (const route of (manifest.routes ?? manifest._?.routes)) {
  const exported = route.endpoint ? await route.endpoint() : {};
  const list = exported.fallback ? [['ANY']] : METHODS.filter((m) => exported[m]).map((m) => [m]);
  if (exported.GET && !exported.HEAD) list.push(['HEAD', 'implicit']);
  if (route.page) list.push(...['GET', 'POST'].filter((m) => !exported[m]).map((m) => [m, 'implicit']));
  for (const one of forms(route.id)) for (const [method, kind] of list) ops.push({ method, raw_path: route.id, ...one, path: BASE + (one.path === '/' ? '' : one.path), ...(kind ? { kind } : {}) });
}
// Addresses that the reroute hook sends to an endpoint: they answer as that endpoint does.
for (const [from, to] of [['/coop/lebensmittel', '/api/foods'], ['/coop/gesund', '/healthz']])
  for (const op of ops.filter((o) => o.path === BASE + to)) ops.push({ ...op, raw_path: from, path: from });
ops.push({ method: 'POST', raw_path: BASE + process.env.APP_HOOK_PATH, path: BASE + process.env.APP_HOOK_PATH, parameters: [] });

const port = await new Promise((done) => {
  const s = createServer().listen(0, '127.0.0.1', () => {
    const { port } = s.address();
    s.close(() => done(port));
  });
});
const server = spawn('node', ['build'], { stdio: 'inherit', env: { ...process.env, PORT: String(port), HOST: '127.0.0.1' } });
process.on('exit', () => server.kill());
for (let i = 0; ; i++) {
  if (await fetch(`http://127.0.0.1:${port}${BASE}/healthz`).then((r) => r.ok, () => false)) break;
  if (i > 100) throw new Error('no server');
  await new Promise((r) => setTimeout(r, 200));
}
await writeTruth({ framework: 'SvelteKit', version, how: 'the route manifest of the built server and the exports of its endpoints; every address called; pages are implicit', ops, call: httpCall(port) });
server.kill();
process.exit(0);
