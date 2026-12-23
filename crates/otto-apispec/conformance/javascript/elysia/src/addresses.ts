import { Elysia, redirect, sse } from 'elysia';

export const addresses = new Elysia()
  .get('/id/1', 'static path')
  .get('/id/:id', ({ params: { id } }) => ({ id }))
  .get('/pair/:id/:name', ({ params: { id, name } }) => ({ id, name }))
  .get('/berth/:id?', ({ params: { id } }) => ({ berth: id ?? 'any' }))
  .get('/documents/*', ({ params }) => ({ rest: params['*'] }))
  .route('M-SEARCH', '/m-search', () => ({ found: 0 }))
  .all('/any', ({ request }) => ({ method: request.method }))
  .options('/probe', ({ status }) => status(204))
  .head('/probe', ({ set }) => {
    set.headers['x-length'] = '3';
  })
  .get('/old', () => redirect('/', 301))
  .get('/events', function* () {
    yield sse({ event: 'tide', data: 'one' });
  })
  .ws('/live', {
    message(ws, message) {
      ws.send(message);
    },
  });
