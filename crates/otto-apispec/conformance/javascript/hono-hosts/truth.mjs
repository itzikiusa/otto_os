// app.routes of the running application. Its first segment is the host, as getPath makes it.
import { readFileSync } from 'node:fs';

import { serve } from '@hono/node-server';

import { httpCall, openApiPaths, writeTruth } from './truth_tool.mjs';

const { version } = JSON.parse(readFileSync('node_modules/hono/package.json'));
const { default: app } = await import('./src/index.ts');

const ops = app.routes.filter((r) => r.method !== 'ALL').map((r) => {
  const [, host, path] = /^\/([^/]+)(\/.*)?$/.exec(r.path);
  return { method: r.method, raw_path: r.path, host, ...openApiPaths(path ?? '/')[0] };
});
const server = serve({ fetch: app.fetch, port: 0, hostname: '127.0.0.1' }, async (info) => {
  await writeTruth({ framework: 'Hono', version, how: 'app.routes of the running application, with the host taken off as its getPath puts it on; every route called over HTTP', ops, call: httpCall(info.port) });
  server.close();
  process.exit(0);
});
