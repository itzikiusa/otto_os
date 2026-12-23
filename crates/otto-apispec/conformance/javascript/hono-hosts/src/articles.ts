import { Hono } from 'hono';

export const articles = new Hono();

articles.get('/', (c) => c.json([{ id: 1, title: 'Rain' }]));
articles.post('/', async (c) => {
  const { title } = await c.req.json<{ title: string }>();
  return c.json({ id: 2, title }, 201);
});
// A form sends POST with "_method=DELETE"; the route stays a DELETE.
articles.delete('/:id', (c) => c.json({ gone: c.req.param('id') }));
articles.post('/:id', (c) => c.json({ id: c.req.param('id') }));
