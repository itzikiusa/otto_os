// Express cannot print its routes, so its router is asked to remember the paths that it receives.
// Every route found this way is then called over HTTP.
import { createRequire } from 'node:module';

import { httpCall, openApiPaths, regexPath, writeTruth } from './truth_tool.mjs';

const require = createRequire(import.meta.url);
const express = require('express');
const { version } = require('express/package.json');
const proto = require('express/lib/router');

const use = proto.use;
proto.use = function (first, ...rest) {
  const before = this.stack.length;
  const result = use.call(this, first, ...rest);
  const pathGiven = typeof (Array.isArray(first) ? first[0] : first) !== 'function';
  for (const layer of this.stack.slice(before)) layer.mountedAt = pathGiven ? [first].flat() : ['/'];
  return result;
};

const app = require('./app');
const join = (a, b) => (b === '/' ? a || '/' : a + b);

function* walk(stack, prefix) {
  for (const layer of stack) {
    if (layer.route) {
      const named = Object.keys(layer.route.methods);
      const methods = named.includes('_all') || named.length > 25 ? ['ANY'] : named.map((m) => m.toUpperCase());
      for (const p of [layer.route.path].flat()) {
        for (const method of methods) {
          if (p instanceof RegExp) {
            const plain = regexPath(p);
            if (plain) yield { method, raw_path: String(p), ...plain, path: prefix + plain.path };
            else yield { method, path: String(p), raw_path: String(p), kind: 'regex', parameters: [] };
          }
          else for (const one of openApiPaths(join(prefix, p))) yield { method, raw_path: join(prefix, p), ...one };
        }
      }
      continue;
    }
    for (const at of layer.mountedAt ?? ['/']) {
      const here = at === '/' ? prefix : prefix + at;
      if (layer.handle.stack) yield* walk(layer.handle.stack, here);
      else if (layer.name === 'serveStatic') yield { method: 'GET', kind: here ? 'static' : 'implicit', ...openApiPaths(`${here}/*`)[0] };
    }
  }
}

const server = app.listen(0, '127.0.0.1', async () => {
  await writeTruth({
    framework: 'Express', version,
    how: 'paths recorded by the framework router while it registered them (Express has no listing), then every route called over HTTP',
    ops: [...walk(app._router.stack, '')], call: httpCall(server.address().port),
  });
  server.close();
  process.exit(0);
});
