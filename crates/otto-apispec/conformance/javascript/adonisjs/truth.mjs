// "node ace list:routes --json" (routes.json), every route then called on the running server.
import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { createServer } from 'node:net';

import { httpCall, openApiPaths, writeTruth } from './truth_tool.mjs';

const json = (f) => JSON.parse(readFileSync(f, 'utf8').replace(/^[^[{]*/, ''));
const listed = json('routes.json');
const ops = [];
for (const { domain, routes } of listed) {
  for (const r of routes) {
    let methods = r.methods;
    if (methods.length > 6) methods = ['ANY'];
    for (const method of methods)
      for (const one of openApiPaths(r.pattern))
        ops.push({ method, raw_path: r.pattern, ...one, ...(domain && domain !== 'root' ? { host: domain.replace(/:(\w+)/g, '{$1}') } : {}), ...(method === 'HEAD' && methods.includes('GET') ? { kind: 'implicit' } : {}) });
  }
}
const port = await new Promise((done) => {
  const s = createServer().listen(0, '127.0.0.1', () => {
    const { port } = s.address();
    s.close(() => done(port));
  });
});
const server = spawn('node', ['--import=@poppinss/ts-exec', 'bin/server.ts'], { stdio: 'inherit', env: { ...process.env, PORT: String(port) } });
process.on('exit', () => server.kill());
for (let i = 0; ; i++) {
  if (await fetch(`http://127.0.0.1:${port}/healthz`).then((r) => r.ok, () => false)) break;
  if (i > 150) throw new Error('no server');
  await new Promise((r) => setTimeout(r, 200));
}
await writeTruth({ framework: 'AdonisJS', version: json('node_modules/@adonisjs/core/package.json').version, how: '"node ace list:routes --json"; every route called over HTTP', ops, call: httpCall(port) });
server.kill();
process.exit(0);
