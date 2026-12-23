import type { FastifyInstance, FastifyPluginCallback } from 'fastify';

function summary(fastify: FastifyInstance) {
  fastify.get('/summary', async () => ({ total: 3 }));
}

export const reports: FastifyPluginCallback = (fastify, opts, done) => {
  summary(fastify);
  fastify.post('/orders', async (request) => {
    const { guest } = request.body as { guest: string };
    return { guest };
  });
  done();
};
