import { serve } from '@hono/node-server';
import { Hono } from 'hono';
import { methodOverride } from 'hono/method-override';

import { articles } from './articles.ts';

// The first segment of every route is the host name.
const app = new Hono({ getPath: (req) => req.url.replace(/^https?:\/([^?]+).*$/, '$1') });

app.use('/www.news.example/articles/*', methodOverride({ app }));

app.get('/www.news.example/', (c) => c.text('news'));
app.get('/www.news.example/today', (c) => c.json({ edition: c.req.query('edition') ?? 'morning' }));
app.route('/www.news.example/articles', articles);
app.get('/img.news.example/:name', (c) => c.json({ name: c.req.param('name') }));
app.post('/www.news.example' + process.env.APP_HOOK_PATH, (c) => c.body(null, 204));

export default app;

if (import.meta.main) {
  serve({ fetch: app.fetch, port: 3000 });
}
