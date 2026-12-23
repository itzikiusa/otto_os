// The manifests that "next build" writes, then every address called with every method on "next start".
import { spawn } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import http from 'node:http';
import { createServer } from 'node:net';

import { httpCall, writeTruth } from './truth_tool.mjs';

const json = (f) => JSON.parse(readFileSync(f));
const { version } = json('node_modules/next/package.json');
const manifest = json('.next/routes-manifest.json');
const base = manifest.basePath;
const port = await new Promise((done) => {
  const s = createServer().listen(0, '127.0.0.1', () => {
    const { port } = s.address();
    s.close(() => done(port));
  });
});
const server = spawn('node', ['node_modules/next/dist/bin/next', 'start', '-p', String(port), '-H', '127.0.0.1'], { stdio: 'inherit' });
process.on('exit', () => server.kill());
for (let i = 0; ; i++) {
  if (await fetch(`http://127.0.0.1:${port}${base}/api/health/`).then((r) => r.ok, () => false)) break;
  if (i > 100) throw new Error('no server');
  await new Promise((r) => setTimeout(r, 300));
}

/** "[id]", "[...rest]" and "[[...rest]]" (with and without it); ":id" and ":rest*" in the configuration. */
function forms(route) {
  const some = /\/\[\[\.\.\.(\w+)\]\]$/.exec(route);
  if (some) return [route.replace(some[0], '') || '/', route.replace(some[0], `/[...${some[1]}]`)].flatMap(forms).map((o) => ({ ...o, optional: true }));
  const parameters = [];
  const path = route.replace(/\[(\.\.\.)?(\w+)\]|:(\w+)(\*|\([^)]*\))?/g, (m, many, a, b, star) => (parameters.push({ name: a ?? b, in: 'path', required: true, ...(many || star === '*' ? { wildcard: true } : {}) }), `{${a ?? b}}`));
  return [{ path, parameters }];
}
const METHODS = ['GET', 'HEAD', 'POST', 'PUT', 'DELETE', 'PATCH', 'OPTIONS'];
const calls = json('truth_calls.json');
const ask = (method, path) => new Promise((done, fail) => {
  const values = calls[`GET ${path}`]?.path ?? {};
  const req = http.request({ host: '127.0.0.1', port, method, path: path.replace(/\{(\w+)\}/g, (m, n) => values[n] ?? '7'), headers: { authorization: 'Bearer letmein', 'x-api-key': 'letmein', connection: 'close' } }, (r) => (r.resume(), done({ status: r.statusCode, allow: r.headers.allow })));
  req.on('error', fail).end();
});
/** The methods that an address answers with something else than 405. */
async function methods(path) {
  const found = {};
  for (const m of METHODS) found[m] = await ask(m, path);
  const yes = METHODS.filter((m) => found[m].status !== 405);
  if (yes.length === METHODS.length && !found.OPTIONS.allow) return [['ANY']];
  return yes.filter((m) => !(m === 'OPTIONS' && found.OPTIONS.allow)).map((m) => [m, m === 'HEAD' && yes.includes('GET') ? 'implicit' : undefined]);
}
const ops = [];
const { locales } = manifest.i18n;
async function add(route, kind, second) {
  for (const one of forms(route)) {
    const path = one.path.replace(/\/?$/, '/'); // trailingSlash: the short form is sent on to this one
    const seen = kind === 'implicit' ? [['GET', kind]] : await methods(path);
    for (const [method, own] of seen) ops.push({ method, raw_path: base + route, ...one, path, ...(own || second ? { kind: 'implicit' } : {}) });
  }
}
if (existsSync('.next/server/pages-manifest.json'))
  for (const route of Object.keys(json('.next/server/pages-manifest.json'))) if (!/^\/_|\/(404|500)$/.test(route)) await add(route, route.startsWith('/api') ? undefined : 'implicit');
const rewrites = Array.isArray(manifest.rewrites) ? manifest.rewrites : Object.values(manifest.rewrites).flat();
// "/:nextInternalLocale(en|de)/x" is "/x", and "/en/x" and "/de/x" beside it.
// A second address for one value or for all of a route with parameters: that route is in the list at its own
// address, so a reader may name these or not.
const again = ['/api/clients/newest', '/archive/:path*'];
for (const r of rewrites) {
  const page = r.destination.includes('/about');
  const short = r.source.replace(/^\/:nextInternalLocale\([^)]*\)/, '');
  await add(short, page ? 'implicit' : undefined, again.includes(short));
  if (short !== r.source) for (const l of locales) for (const one of forms(short)) ops.push({ method: 'ANY', kind: 'implicit', raw_path: r.source, ...one, path: `/${l}${one.path}/` });
}
for (const r of manifest.redirects) if (!r.internal) await add(r.source.replace(base, ''), 'implicit');

await writeTruth({ framework: 'Next.js', version, how: 'the route manifests of "next build", then every address called with every method on "next start"; pages and generated files are implicit', ops, call: httpCall(port) });
server.kill();
process.exit(0);
