// Express cannot print its routes, so its router is asked to remember the paths that it receives.
// Every route found this way is then called over HTTP.
import { createRequire } from 'node:module';

import { httpCall, openApiPaths, regexPath, writeTruth } from './truth_tool.mjs';

const require = createRequire(import.meta.url);
const fromExpress = createRequire(require.resolve('express'));
const Router = fromExpress('router');
const { version } = require('express/package.json');

const use = Router.prototype.use;
Router.prototype.use = function (first, ...rest) {
  const before = this.stack.length;
  const result = use.call(this, first, ...rest);
  const pathGiven = typeof (Array.isArray(first) ? first[0] : first) !== 'function';
  for (const layer of this.stack.slice(before)) layer.mountedAt = pathGiven ? [first].flat() : ['/'];
  return result;
};
const express = require('express');
const appUse = express.application.use;
express.application.use = function (first, ...rest) {
  const apps = [first, ...rest].flat().filter((f) => f?.handle && f?.set);
  const before = this.router.stack.length;
  const result = appUse.call(this, first, ...rest);
  this.router.stack.slice(before).forEach((l, i) => apps[i] && (l.app = apps[i]));
  return result;
};

const { createApp } = await import('./src/app.ts');

const join = (a, b) => (b === '/' ? a || '/' : a + b);
function* walk(stack, prefix) {
  for (const layer of stack) {
    if (layer.route) {
      for (const p of [layer.route.path].flat()) {
        // app.all() registers every method that Node knows, router.all() a flag.
        const named = Object.keys(layer.route.methods);
        const methods = named.includes('_all') || named.length > 25 ? ['ANY'] : named.map((m) => m.toUpperCase());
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
    const inner = layer.app?.router?.stack ?? layer.handle.stack;
    for (const at of layer.mountedAt) {
      if (inner) yield* walk(inner, at === '/' ? prefix : prefix + at);
      else if (layer.handle.name === 'serveStatic') yield { method: 'GET', kind: 'static', ...openApiPaths(`${prefix}${at}/*`)[0] };
    }
  }
}

const app = createApp();
const server = app.listen(0, '127.0.0.1', async () => {
  await writeTruth({
    framework: 'Express', version,
    how: 'paths recorded by the framework router while it registered them (Express has no listing), then every route called over HTTP',
    ops: [...walk(app.router.stack, '')], call: httpCall(server.address().port),
  });
  server.close();
  process.exit(0);
});
