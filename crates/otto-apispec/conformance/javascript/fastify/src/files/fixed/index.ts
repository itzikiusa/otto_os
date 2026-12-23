import type { FastifyInstance } from 'fastify';

export default async function (fastify: FastifyInstance) {
  fastify.get('/fixed', async () => ({ fixed: true }));
}

export const prefixOverride = '/top';
