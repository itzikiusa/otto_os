import type { TypeBoxTypeProvider } from '@fastify/type-provider-typebox';
import { Type } from '@sinclair/typebox';
import type { FastifyInstance } from 'fastify';

export async function adminRoutes(instance: FastifyInstance) {
  const app = instance.withTypeProvider<TypeBoxTypeProvider>();

  // Counts for everything in this plugin.
  app.addHook('onRequest', async (request, reply) => {
    if (request.headers['x-api-key'] !== 'letmein') return reply.code(401).send({ error: 'key needed' });
  });

  app.delete('/cache/:region', async (request, reply) => reply.code(204).send());
  app.put('/users/:name', {
    schema: {
      params: Type.Object({ name: Type.String() }),
      body: Type.Object({ role: Type.Union([Type.Literal('cook'), Type.Literal('host')]), age: Type.Optional(Type.Integer()) }),
      response: { 200: Type.Object({ name: Type.String(), role: Type.String() }) },
    },
  }, async (request) => ({ name: request.params.name, role: request.body.role }));
  app.get('/session', async (request) => ({ theme: request.cookies.theme, trace: request.headers['x-trace-id'] ?? 'none' }));
}
