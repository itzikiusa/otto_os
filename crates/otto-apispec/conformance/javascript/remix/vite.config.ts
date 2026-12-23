import { vitePlugin as remix } from '@remix-run/dev';
import { defineConfig } from 'vite';

export default defineConfig({
  resolve: { alias: { '~': new URL('./app', import.meta.url).pathname } },
  plugins: [
    remix({
      ignoredRouteFiles: ['**/*.css'],
      routes(defineRoutes) {
        return defineRoutes((route) => {
          route(process.env.APP_HOOK_PATH!, 'extra/hook.ts');
          route(process.env.FEED_PATH ?? '/feed.xml', 'extra/ping.ts');
          route('/tuner', 'extra/tuner.tsx', () => {
            route(':band', 'extra/band.ts');
          });
        });
      },
    }),
  ],
});
