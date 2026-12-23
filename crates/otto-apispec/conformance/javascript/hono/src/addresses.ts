import { Hono } from 'hono';
import { stream, streamSSE } from 'hono/streaming';

export const addresses = new Hono();

addresses.get('/wild/*/card', (c) => c.text('GET /wild/*/card'));
addresses.all('/hello', (c) => c.text('Any Method /hello'));
addresses.on('PURGE', '/cache', (c) => c.text('PURGE Method /cache'));
addresses.on(['PUT', 'DELETE'], '/post', (c) => c.text('PUT or DELETE /post'));
addresses.on('GET', ['/greeting', '/ja/greeting', '/en/greeting'], (c) => c.text('Hello'));
addresses.query('/lookup', (c) => c.json({ found: 1 }));
addresses.get('/user/:name', async (c) => c.json({ name: c.req.param('name') }));
addresses.get('/posts/:id/comment/:comment_id', async (c) => {
  const { id, comment_id } = c.req.param();
  return c.json({ id, comment_id });
});
addresses.get('/animal/:type?', (c) => c.json({ type: c.req.param('type') ?? 'any' }));
addresses.get('/archive/:date{[0-9]+}/:title{[a-z]+}', async (c) => c.json(c.req.param()));
addresses.get('/pictures/:filename{.+\\.png}', async (c) => c.json({ filename: c.req.param('filename') }));
addresses.get('/documents/*', (c) => c.json({ path: c.req.path }));

addresses
  .get('/endpoint', (c) => c.text('GET /endpoint'))
  .post((c) => c.text('POST /endpoint'))
  .delete((c) => c.text('DELETE /endpoint'));

addresses.options('/probe', (c) => c.body(null, 204));
addresses.get('/old', (c) => c.redirect('/', 301));
addresses.get('/export', (c) => stream(c, async (s) => void (await s.write('id\n1\n'))));
addresses.get('/events', (c) => streamSSE(c, async (s) => void (await s.writeSSE({ data: 'one' }))));
