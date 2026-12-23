// Copied to modules/ for the listing: writes the handlers that the server was built from.
import { writeFileSync } from 'node:fs';

export default function (options, nuxt) {
  nuxt.hook('nitro:init', (nitro) => {
    nitro.hooks.hook('compiled', () => {
      const handlers = [...nitro.scannedHandlers, ...nitro.options.handlers].map(({ route, method, handler, middleware, env }) => ({ route, method, handler: String(handler), middleware, env }));
      writeFileSync('handlers.json', JSON.stringify({ handlers, rules: nitro.options.routeRules }));
    });
  });
}
