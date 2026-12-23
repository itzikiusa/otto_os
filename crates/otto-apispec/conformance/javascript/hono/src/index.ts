import { serve } from '@hono/node-server';
import { serveStatic } from '@hono/node-server/serve-static';
import { Hono } from 'hono';
import { bearerAuth } from 'hono/bearer-auth';
import { mount } from 'hono/mount';

import { addresses } from './addresses.ts';
import { admin } from './admin.ts';
import { films } from './films.ts';
import legacy from './legacy.ts';
import { screens } from './screens.ts';

const app = new Hono();
const BASE = '/api';

app.use(async (c, next) => {
  await next();
  c.header('X-App', 'cinema');
});
app.get('/', (c) => c.html('<h1>Cinema</h1>'));
app.get('/healthz', (c) => c.text('ok'));

const api = new Hono().basePath(BASE);
api.route('/v1/films', films);
api.get('/me', bearerAuth({ token: 'letmein' }), (c) => c.json({ name: 'Kim' }));

app.route('/', addresses);
app.route('/', api);
app.route('/admin', admin);
app.route('/screens', screens);
app.all('/legacy/*', mount(legacy.fetch));
app.use('/assets/*', serveStatic({ root: './public' }));

app.post(process.env.APP_HOOK_PATH!, (c) => c.body(null, 204));
app.get(process.env.FEED_PATH ?? '/feed.xml', (c) => c.json({ pong: true }));
for (const day of ['friday', 'sunday']) {
  app.get(`/days/${day}`, (c) => c.json({ day }));
}

app.notFound((c) => c.json({ error: 'not found' }, 404));

export { screens };
export default app;

if (import.meta.main) {
  serve({ fetch: app.fetch, port: 3000 });
}
