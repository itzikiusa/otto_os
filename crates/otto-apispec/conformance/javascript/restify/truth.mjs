// server.router.getRoutes() of the running server.
import { createRequire } from 'node:module';

import { httpCall, openApiPaths, writeTruth } from './truth_tool.mjs';

const require = createRequire(import.meta.url);
const { createServer } = require('./app.js');
const { version } = require('restify/package.json');

const server = createServer();
const ops = Object.values(server.router.getRoutes()).flatMap((r) => {
  const plain = r.path.replace(/\((?:[^()]|\([^()]*\))*\)/g, '');
  return openApiPaths(plain).map((one) => ({ method: r.method, raw_path: r.path, ...one, ...(/^\/(public|files)\/\*/.test(r.path) ? { kind: 'static' } : {}) }));
});
server.listen(0, '127.0.0.1', async () => {
  await writeTruth({ framework: 'Restify', version, how: 'router.getRoutes() of the running server; every route called over HTTP', ops, call: httpCall(server.address().port) });
  server.close();
  process.exit(0);
});
