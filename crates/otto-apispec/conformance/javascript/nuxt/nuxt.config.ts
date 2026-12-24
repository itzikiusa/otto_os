export default defineNuxtConfig({
  compatibilityDate: '2025-07-15',
  modules: ['./extras/tuner'],
  serverHandlers: [
    { route: process.env.APP_HOOK_PATH, method: 'post', handler: '~~/server/handlers/hook.ts' },
    { route: process.env.FEED_PATH ?? '/feed.xml', method: 'get', handler: '~~/server/handlers/ping.ts' },
    ...['jazz', 'folk'].map((kind) => ({ route: `/kinds/${kind}`, method: 'get' as const, handler: '~~/server/handlers/ping.ts' })),
  ],
  nitro: { experimental: { openAPI: true }, openAPI: { production: 'runtime' } },
  routeRules: {
    '/old': { redirect: '/' },
    '/mirror/**': { proxy: '/api/documents/**' },
    '/api/cached': { cache: { maxAge: 60 } },
  },
});
