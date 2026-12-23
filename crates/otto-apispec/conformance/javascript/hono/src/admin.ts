import { Hono } from 'hono';
import { getCookie } from 'hono/cookie';
import { createFactory } from 'hono/factory';

const factory = createFactory();

const needsKey = factory.defineMiddleware(async (c, next) => {
  if (c.req.header('X-Api-Key') !== 'letmein') return c.json({ error: 'key needed' }, 401);
  await next();
});

const dropCache = factory.defineHandler((c) => c.body(null, 204));

export const admin = new Hono();
admin.use('*', needsKey);
admin.delete('/cache/:region', dropCache);
admin.get('/session', (c) => c.json({ theme: getCookie(c, 'theme'), trace: c.req.header('X-Trace-Id') ?? 'none' }));
