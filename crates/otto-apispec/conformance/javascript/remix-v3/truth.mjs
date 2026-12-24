// The router puts every route into a matcher that can be handed in; this one remembers them.
import { readFileSync } from 'node:fs';
import http from 'node:http';

import { createRequestListener } from 'remix/node-fetch-server';
import { createMultiMatcher } from 'remix/route-pattern/match';

import { httpCall, openApiPaths, writeTruth } from './truth_tool.mjs';

const { createAppRouter } = await import('./app/router.ts');
const { version } = JSON.parse(readFileSync('node_modules/remix/package.json'));

const seen = [];
const matcher = createMultiMatcher();
const add = matcher.add.bind(matcher);
matcher.add = (pattern, data) => (seen.push(data), add(pattern, data));
const router = createAppRouter(matcher);

const ops = seen.flatMap((r) => {
  let raw = String(r.pattern);
  const whole = /^(?:\w+)?:\/\/([^/]+)(\/.*)$/.exec(raw);
  const [path, search] = (whole ? whole[2] : raw.startsWith('/') ? raw : '/' + raw).split('?');
  const query = search ? search.split('&').map((q) => ({ name: q.split('=')[0], in: 'query', required: true })) : [];
  const braces = path.replaceAll('(', '{').replaceAll(')', '}');
  return openApiPaths(braces).map((one) => ({ method: r.method, raw_path: raw, ...one, path: one.path || '/', parameters: [...one.parameters, ...query], ...(whole ? { host: whole[1] } : {}) }));
});
const server = http.createServer(createRequestListener((request) => router.fetch(request)));
server.listen(0, '127.0.0.1', async () => {
  await writeTruth({ framework: 'Remix 3', version, how: 'the routes that the running router put into its matcher; every route called over HTTP', ops, call: httpCall(server.address().port) });
  server.close();
  process.exit(0);
});
