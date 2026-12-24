// server.table() of the running server.
import { createRequire } from 'node:module';

import { httpCall, writeTruth } from './truth_tool.mjs';

const require = createRequire(import.meta.url);
const { init } = require('./lib/server.js');
const { version } = require('@hapi/hapi/package.json');

const server = await init();
await server.start();

/** "{id}", "{id?}" (two addresses), "{rest*}", "{pair*2}". */
function forms(path) {
  const optional = /\/?\{(\w+)(\?|\*)\}/.exec(path);
  if (optional?.[2] === '?') {
    const whole = optional[0].startsWith('/') && optional.index + optional[0].length === path.length;
    return [path.replace(optional[0], optional[0].replace('?', '')), path.replace(optional[0], whole ? '' : optional[0].startsWith('/') ? '/' : '') || '/']
      .flatMap(forms).map((o) => ({ ...o, optional: true }));
  }
  const parameters = [];
  const clean = path.replace(/\{(\w+)(\*\d*)?\}/g, (m, name, many) => (parameters.push({ name, in: 'path', required: true, ...(many ? { wildcard: true } : {}) }), `{${name}}`));
  return [{ path: clean, parameters }];
}
const ops = server.table().flatMap((r) => {
  const hosts = [r.settings.vhost ?? undefined].flat();
  const directory = r.settings.handler?.directory || String(r.path).startsWith('/assets/');
  return hosts.flatMap((host) => forms(r.path).map((one) => ({
    method: r.method === '*' ? 'ANY' : r.method.toUpperCase(), raw_path: r.path, ...one,
    ...(host ? { host } : {}), ...(r.settings.isInternal ? { kind: 'implicit' } : directory ? { kind: 'static' } : {}),
  })));
});
await writeTruth({ framework: 'Hapi', version, how: 'server.table() of the server that Glue composed; every route called over HTTP', ops, call: httpCall(server.info.port) });
await server.stop();
process.exit(0);
