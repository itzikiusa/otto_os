import { bearer } from '@elysiajs/bearer';
import { Elysia, t } from 'elysia';

const boat = { id: 1, name: 'Gull', length: 7.5, rented: false, tags: ['red'] };

const auth = new Elysia({ name: 'auth' }).use(bearer()).macro({
  isSignedIn: {
    beforeHandle({ bearer, status, set }: any) {
      if (bearer !== 'letmein') {
        set.headers['WWW-Authenticate'] = 'Bearer';
        return status(401, { error: 'login needed' });
      }
    },
  },
});

const Boat = t.Object({
  id: t.Integer(),
  name: t.String(),
  length: t.Number(),
  rented: t.Boolean(),
  tags: t.Array(t.String()),
});

export const boats = new Elysia({ prefix: '/v1/boats', tags: ['boats'] })
  .use(auth)
  .model({
    newBoat: t.Object({ name: t.String({ minLength: 1 }), length: t.Optional(t.Number()), kind: t.Optional(t.Union([t.Literal('sail'), t.Literal('motor')])) }),
  })
  .get('/', ({ query: { limit, tag } }) => ({ boats: Array(Math.min(limit, 2)).fill(boat), tag }), {
    query: t.Object({ limit: t.Integer({ default: 10 }), tag: t.Optional(t.String()) }),
    response: t.Object({ boats: t.Array(Boat), tag: t.Optional(t.String()) }),
  })
  .post('/', ({ body, status }) => status(201, { ...boat, id: 2, name: body.name, length: body.length ?? 3.5 }), {
    isSignedIn: true,
    body: 'newBoat',
    response: { 201: Boat, 401: t.Object({ error: t.String() }) },
    detail: { summary: 'Adds a boat' },
  })
  .get('/:id', ({ params: { id }, status }) => (id === 0 ? status(404, { error: 'no such boat' }) : { ...boat, id }), {
    params: t.Object({ id: t.Integer() }),
  })
  .delete('/:id', ({ status }) => status(204), { isSignedIn: true })
  // No schema.
  .patch('/:id', ({ body }) => ({ ...boat, name: (body as { name: string }).name }))
  .put('/:id/photo', ({ body: { photo, note } }) => ({ name: photo.name, note }), {
    body: t.Object({ photo: t.File(), note: t.Optional(t.String()) }),
  })
  .guard({ body: t.Object({ guest: t.String() }) }, (app) =>
    app
      .post('/:id/bookings', ({ body }) => ({ guest: body.guest }))
      .post('/:id/waiting-list', ({ body: { guest } }) => ({ waiting: guest })),
  )
  .group('/:id/crew', { query: t.Object({ role: t.Optional(t.String()) }) }, (app) => app.get('/', ({ query }) => [{ role: query.role ?? 'cook' }]));
