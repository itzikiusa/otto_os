import { zValidator } from '@hono/zod-validator';
import { Hono } from 'hono';
import { bearerAuth } from 'hono/bearer-auth';
import { defineHandler } from 'hono/handler';
import { validator } from 'hono/validator';
import { z } from 'zod';

const film = { id: 1, title: 'Waves', minutes: 90, rating: 7.5, seen: false, tags: ['sea'] };
const login = bearerAuth({ token: 'letmein' });

const newFilm = z.object({
  title: z.string().min(1),
  minutes: z.number().int().optional(),
  kind: z.enum(['short', 'long']).default('long'),
});

export const films = new Hono()
  .get('/', zValidator('query', z.object({ limit: z.coerce.number().int().default(10), tag: z.string().optional() })), (c) => {
    const { limit, tag } = c.req.valid('query');
    return c.json({ films: Array(Math.min(limit, 2)).fill(film), tag });
  })
  .post('/', login, zValidator('json', newFilm), (c) => {
    const data = c.req.valid('json');
    return c.json({ ...film, id: 2, title: data.title, kind: data.kind }, 201);
  })
  .get('/:id', (c) => {
    const id = Number(c.req.param('id'));
    if (id === 0) return c.notFound();
    return c.json({ ...film, id });
  })
  .patch('/:id', async (c) => {
    const { title } = await c.req.json<{ title: string }>();
    return c.json({ ...film, title });
  })
  .delete('/:id', login, (c) => c.body(null, 204));

films.post('/:id/reviews', validator('form', (value, c) => {
  const text = value['text'];
  if (!text || typeof text !== 'string') return c.text('Invalid!', 400);
  return { text };
}), (c) => c.json({ text: c.req.valid('form').text }, 201));

films.put('/:id/poster', async (c) => {
  const body = await c.req.parseBody();
  const poster = body['poster'] as File;
  return c.json({ name: poster.name });
});

films.post('/:id/seats', defineHandler({ json: z.object({ row: z.string(), seat: z.number().int() }) })(async (c, { json }) => {
  c.status(201);
  return { row: json.row, seat: json.seat };
}));
