import type { FastifyReply, FastifyRequest } from 'fastify';
import fp from 'fastify-plugin';

declare module 'fastify' {
  interface FastifyInstance {
    authenticate: (request: FastifyRequest, reply: FastifyReply) => Promise<void>;
  }
}

export default fp(async (app) => {
  app.decorate('authenticate', async (request: FastifyRequest, reply: FastifyReply) => {
    if (request.headers.authorization !== 'Bearer letmein') {
      await reply.code(401).header('www-authenticate', 'Bearer').send({ error: 'login needed' });
    }
  });
  // Registered without a scope of its own, so this one has no prefix.
  app.get('/whoami', { onRequest: [app.authenticate] }, async () => ({ name: 'Kim' }));
});
