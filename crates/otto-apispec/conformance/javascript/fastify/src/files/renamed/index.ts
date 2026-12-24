import type { FastifyInstance } from 'fastify';

export default async function (fastify: FastifyInstance) {
  fastify.get('/', async () => ({ renamed: true }));
}

export const autoPrefix = '/other-name';
