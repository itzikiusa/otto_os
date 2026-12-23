import type { IncomingMessage } from 'node:http';
import { join } from 'node:path';

import autoload from '@fastify/autoload';
import cookie from '@fastify/cookie';
import formbody from '@fastify/formbody';
import multipart from '@fastify/multipart';
import fastifyStatic from '@fastify/static';
import websocket from '@fastify/websocket';
import Fastify, { type FastifyInstance, type RouteOptions } from 'fastify';

import auth from './plugins/auth.ts';
import addressRoutes from './routes/addresses.ts';
import { adminRoutes } from './routes/admin.ts';
import { reports } from './routes/reports.ts';
import stationRoutes from './routes/stations.ts';

const PREFIX = '/api';
const root = import.meta.dirname;

export async function buildApp(onRoute?: (route: RouteOptions) => void) {
  const app: FastifyInstance = Fastify({
    logger: false,
    routerOptions: {
      constraints: {
        // An own rule: the same address may answer per region.
        region: {
          name: 'region',
          storage() {
            const handlers = new Map<string, unknown>();
            return {
              get: (key: string) => handlers.get(key) ?? null,
              set: (key: string, handler: unknown) => void handlers.set(key, handler),
            };
          },
          deriveConstraint: (request: IncomingMessage) => request.headers['x-region'],
          validate(value: unknown) {
            if (typeof value !== 'string') throw new Error('a region is text');
          },
        },
      },
    },
  });
  if (onRoute) app.addHook('onRoute', onRoute);

  app.addSchema({
    $id: 'reading',
    type: 'object',
    required: ['at', 'celsius'],
    properties: { at: { type: 'string', format: 'date-time' }, celsius: { type: 'number' } },
  });

  await app.register(cookie);
  await app.register(formbody);
  await app.register(multipart);
  await app.register(websocket);
  await app.register(auth);
  await app.register(fastifyStatic, { root: join(root, '..', 'public'), prefix: '/public/' });

  app.get('/', async (request, reply) => reply.type('text/html').send('<h1>Weather</h1>'));
  app.get('/healthz', { logLevel: 'silent' }, async () => 'ok');

  await app.register(addressRoutes);
  await app.register(stationRoutes, { prefix: `${PREFIX}/v1/stations` });
  await app.register(adminRoutes, { prefix: '/admin' });
  app.register(reports, { prefix: '/reports' });
  // One plugin under two prefixes.
  app.register(reports, { prefix: PREFIX + '/v2/reports' });
  app.register(import('./routes/lazy.ts'), { prefix: '/lazy' });
  app.register(autoload, { dir: join(root, 'files'), routeParams: true, options: { prefix: '/files' } });

  app.post(process.env.APP_HOOK_PATH!, async (request, reply) => reply.code(204).send());
  app.get(process.env.FEED_PATH ?? '/feed.xml', async () => ({ pong: true }));
  for (const kind of ['rain', 'wind']) {
    app.get(`/kinds/${kind}`, async () => ({ kind }));
  }

  app.setNotFoundHandler((request, reply) => reply.code(404).send({ error: 'not found' }));
  await app.ready();
  return app;
}
