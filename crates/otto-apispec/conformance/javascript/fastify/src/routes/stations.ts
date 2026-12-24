import type { FastifyPluginAsync } from 'fastify';

interface Station {
  id: number;
  name: string;
  height: number;
  active: boolean;
  tags: string[];
}

const station: Station = { id: 1, name: 'Hill', height: 12.5, active: true, tags: ['north'] };

const stationSchema = {
  type: 'object',
  properties: {
    id: { type: 'integer' },
    name: { type: 'string' },
    height: { type: 'number' },
    active: { type: 'boolean' },
    tags: { type: 'array', items: { type: 'string' } },
  },
} as const;

const createOpts = {
  schema: {
    summary: 'Adds a station',
    tags: ['stations'],
    body: {
      type: 'object',
      required: ['name'],
      properties: {
        name: { type: 'string', minLength: 1 },
        height: { type: 'number' },
        kind: { type: 'string', enum: ['hill', 'coast'] },
      },
    },
    response: { 201: stationSchema, 401: { type: 'object', properties: { error: { type: 'string' } } } },
  },
};

const stationRoutes: FastifyPluginAsync = async (fastify, opts) => {
  fastify.get('/', {
    schema: {
      querystring: { type: 'object', properties: { limit: { type: 'integer', default: 10 }, tag: { type: 'string' } } },
      response: { '2xx': { type: 'array', items: stationSchema } },
    },
  }, async () => [station]);

  fastify.post('/', { ...createOpts, preHandler: fastify.authenticate }, async (request, reply) => {
    const { name, height = 1.5 } = request.body as { name: string; height?: number };
    return reply.code(201).send({ ...station, id: 2, name, height });
  });

  // Typed by its generic argument only.
  fastify.get<{ Params: { id: string }; Querystring: { units?: string } }>('/:id', async (request, reply) => {
    if (request.params.id === '0') return reply.code(404).send({ error: 'no such station' });
    return { id: Number(request.params.id), units: request.query.units ?? 'metric' };
  });

  fastify.patch<{ Params: { id: string }; Body: { name: string } }>('/:id', async (request) => {
    const { name } = request.body;
    return { id: Number(request.params.id), name };
  });

  fastify.delete('/:id', { onRequest: [fastify.authenticate] }, async (request, reply) => reply.status(204).send());

  fastify.post('/:id/readings', { schema: { body: { $ref: 'reading#' }, response: { 200: { type: 'array', items: { $ref: 'reading#' } } } } }, async (request) => [request.body]);

  fastify.put('/:id/photo', async (request) => {
    const photo = await request.file();
    await photo!.toBuffer();
    return { name: photo!.filename };
  });

  fastify.register(async (inner) => {
    inner.get('/list', async () => ['a']);
    inner.get('/', { prefixTrailingSlash: 'no-slash' }, async () => ({ alerts: 0 }));
  }, { prefix: '/:id/alerts' });
};

export default stationRoutes;
