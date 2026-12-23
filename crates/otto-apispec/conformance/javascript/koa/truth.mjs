// Every router keeps its layers with the full path; mounted applications are asked in the same way.
import { readFileSync } from 'node:fs';

import { httpCall, openApiPaths, regexPath, writeTruth } from './truth_tool.mjs';

const { createApp } = await import('./src/app.js');
const pkg = (name) => JSON.parse(readFileSync(`node_modules/${name}/package.json`)).version;

const app = createApp();
// koa-mount hides the application that it wraps.
const { mounted } = await import('./src/legacy.js');

function* rows(middleware, prefix = '') {
  for (const m of middleware) {
    const router = m.router;
    if (router) {
      const hosts = [router.host].flat().map((h) => (h === undefined || h instanceof RegExp ? undefined : h));
      for (const layer of router.stack) {
        if (!layer.methods.length) continue;
        let methods = layer.methods;
        if (methods.length > 20) methods = ['ANY'];
        for (const method of methods) {
          for (const host of layer.host ? [layer.host].flat() : hosts) {
            const raw = layer.path;
            const auto = method === 'HEAD' && layer.methods.includes('GET');
            if (raw instanceof RegExp) {
              const plain = regexPath(raw);
              if (plain) yield { method, raw_path: String(raw), ...plain, path: prefix + plain.path, ...(auto ? { kind: 'implicit' } : {}) };
              else yield { method, path: String(raw), raw_path: String(raw), kind: auto ? 'implicit' : 'regex', parameters: [] };
              continue;
            }
            const full = (prefix + raw).replace(/(.)\/$/, '$1');
            for (const one of openApiPaths(full))
              yield { method, raw_path: prefix + raw, ...one, path: one.path.replace(/\/\/+/g, '/'), ...(auto ? { kind: 'implicit' } : {}), ...(typeof host === 'string' ? { host } : {}) };
          }
        }
      }
    }
  }
}
const ops = [...rows(app.middleware), ...rows(mounted.middleware, '/legacy')];
ops.push({ method: 'GET', kind: 'static', ...openApiPaths('/assets/*')[0] });
const server = app.listen(0, '127.0.0.1', async () => {
  await writeTruth({
    framework: 'Koa', version: pkg('koa') + ' with @koa/router ' + pkg('@koa/router'),
    how: 'the layers of the running routers; every route called over HTTP', ops, call: httpCall(server.address().port),
  });
  server.close();
  process.exit(0);
});
