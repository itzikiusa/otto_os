// "remix routes --json" (routes.json) and the exports of each built route; every address called with every method.
import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import http from 'node:http';
import { createServer } from 'node:net';

import { httpCall, writeTruth } from './truth_tool.mjs';

const tree = JSON.parse(readFileSync('routes.json', 'utf8').replace(/^[^[]*/, ''));
const { version } = JSON.parse(readFileSync('node_modules/@remix-run/node/package.json'));
const { routes } = await import('./build/server/index.js');
const port = await new Promise((done) => {
  const s = createServer().listen(0, '127.0.0.1', () => {
    const { port } = s.address();
    s.close(() => done(port));
  });
});
const server = spawn('node', ['node_modules/@remix-run/serve/dist/cli.js', 'build/server/index.js'], { stdio: 'inherit', env: { ...process.env, PORT: String(port), HOST: '127.0.0.1' } });
process.on('exit', () => server.kill());
for (let i = 0; ; i++) {
  if (await fetch(`http://127.0.0.1:${port}/healthz`).then((r) => r.ok, () => false)) break;
  if (i > 100) throw new Error('no server');
  await new Promise((r) => setTimeout(r, 200));
}
const ask = (method, path) => new Promise((done, fail) => {
  const headers = { 'x-api-key': 'letmein', authorization: 'Bearer letmein', connection: 'close' };
  http.request({ host: '127.0.0.1', port, method, path: path.replace(/\{\w+\}/g, '7'), headers }, (r) => (r.resume(), done(r.statusCode))).on('error', fail).end();
});
function forms(path) {
  const maybe = /\/:?(\w+)\?/.exec(path);
  if (maybe) return [path.replace(maybe[0], maybe[0].slice(0, -1)), path.replace(maybe[0], '') || '/'].flatMap(forms).map((o) => ({ ...o, optional: true }));
  const parameters = [];
  const clean = path.replace(/:(\w+)|\*$/g, (m, name) => (parameters.push({ name: name ?? 'path', in: 'path', required: true, ...(name ? {} : { wildcard: true, unnamed: true }) }), `{${name ?? 'path'}}`));
  return [{ path: clean, parameters }];
}
const ops = [];
async function walk(list, prefix) {
  for (const r of list) {
    const full = r.path?.startsWith('/') ? r.path : (prefix + (r.path ? '/' + r.path : '')) || '/';
    const module = routes[r.id]?.module ?? {};
    if (r.id !== 'root' && (module.loader || module.action || module.default)) {
      const page = !!module.default;
      for (const one of forms(full)) {
        if (page) ops.push({ method: 'GET', kind: 'implicit', raw_path: full, ...one });
        else if (module.loader) ops.push({ method: 'GET', raw_path: full, ...one }, { method: 'HEAD', kind: 'implicit', raw_path: full, ...one });
        if (module.action)
          for (const method of ['POST', 'PUT', 'PATCH', 'DELETE'])
            if ((await ask(method, one.path)) !== 405) ops.push({ method, raw_path: full, ...one, ...(page ? { kind: 'implicit' } : {}) });
      }
    }
    await walk(r.children ?? [], full === '/' ? '' : full);
  }
}
await walk(tree, '');
await writeTruth({ framework: 'Remix', version, how: '"remix routes --json" and the exports of the built route modules; every address called with every method; pages are implicit', ops, call: httpCall(port) });
server.kill();
process.exit(0);
