import { Elysia, t } from 'elysia';

/** The check counts for every route below it. */
export const admin = new Elysia({ prefix: '/admin' })
  .onBeforeHandle(({ request, status }) => {
    if (request.headers.get('x-api-key') !== 'letmein') return status(401, { error: 'key needed' });
  })
  .delete('/cache/:region', ({ status }) => status(204))
  .get('/session', ({ cookie: { theme }, headers }) => ({ theme: theme.value, trace: headers['x-trace-id'] ?? 'none' }), {
    cookie: t.Cookie({ theme: t.Optional(t.String()) }),
    headers: t.Object({ 'x-trace-id': t.Optional(t.String()) }),
  });
