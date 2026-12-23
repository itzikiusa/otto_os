import type { FastifyInstance } from 'fastify';

/** Every way to write an address. */
export default async function addressRoutes(fastify: FastifyInstance) {
  fastify.get('/example/:userId', (request, reply) => {
    reply.send(request.params);
  });
  fastify.get('/example/:userId/:secretToken', async (request) => request.params);
  fastify.get('/documents/*', async (request) => ({ rest: (request.params as Record<string, string>)['*'] }));
  fastify.get('/pictures/:file(^\\d+).png', async (request) => request.params);
  fastify.get('/near/:lat-:lng/radius/:r', async (request) => request.params);
  fastify.get('/at/:hour(^\\d{2})h:minute(^\\d{2})m', async (request) => request.params);
  fastify.get('/posts/:id?', async (request) => ({ id: (request.params as { id?: string }).id ?? 'all' }));
  fastify.post('/name::verb', async () => ({ verb: true }));

  fastify.route({
    method: ['PUT', 'POST'],
    url: '/echo',
    handler: async (request) => ({ method: request.method }),
  });
  fastify.route({ method: 'GET', path: '/by-path', handler: async () => ({ path: true }) });
  fastify.all('/any', async (request) => ({ method: request.method }));
  fastify.head('/probe', async (request, reply) => reply.send());
  fastify.options('/probe', async (request, reply) => reply.code(204).send());

  fastify.addHttpMethod('PROPFIND', { hasBody: true });
  fastify.route({ method: 'PROPFIND', url: '/folder', handler: async () => ({ files: [] }) });

  fastify.route({ method: 'GET', url: '/forecast', constraints: { version: '1.2.0' }, handler: async () => ({ sun: true }) });
  fastify.get('/rates', { constraints: { host: 'partners.example' } }, async () => ({ rate: 3.5 }));

  fastify.get('/tides', { constraints: { region: 'north' } }, async () => ({ high: '06:10' }));
  fastify.route({ method: 'POST', url: '/tides', constraints: { region: 'south' }, handler: async (request, reply) => reply.code(201).send({ region: 'south' }) });

  fastify.get('/live', { websocket: true }, (socket) => {
    socket.close();
  });
  fastify.get('/old', (request, reply) => reply.redirect('/', 301));
  fastify.get('/export', async (request, reply) => {
    reply.header('content-type', 'text/csv');
    return 'id\n1\n';
  });
}
