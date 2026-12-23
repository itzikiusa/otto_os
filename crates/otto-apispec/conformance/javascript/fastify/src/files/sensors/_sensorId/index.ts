import type { FastifyInstance } from 'fastify';

export default async function (fastify: FastifyInstance) {
  fastify.get('/', async (request) => request.params);
  fastify.get('/level', async () => ({ level: 2 }));
}
