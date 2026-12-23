import { openapi } from '@elysiajs/openapi';
import { staticPlugin } from '@elysiajs/static';
import { Elysia } from 'elysia';

import { addresses } from './addresses';
import { admin } from './admin';
import { boats } from './boats';
import { legacy } from './legacy';

const version = (number: number) => new Elysia({ prefix: `/v${number}` }).get('/version', { number });

// A plugin as a function.
const tides = (app: Elysia) => app.get('/tides', () => ({ high: '07:10' }));

export const app = new Elysia()
  .use(openapi())
  .use(staticPlugin({ assets: 'public', prefix: '/public', alwaysStatic: false }))
  .get('/', ({ set }) => {
    set.headers['content-type'] = 'text/html';
    return '<h1>Marina</h1>';
  })
  .get('/healthz', 'ok')
  .use(addresses)
  .group('/api', (app) => app.use(boats).use(version(1)).use(version(2)))
  .use(admin)
  .use(tides)
  .use(import('./lazy'))
  .mount('/legacy', legacy.fetch)
  .post(process.env.APP_HOOK_PATH!, ({ status }) => status(204))
  .get(process.env.FEED_PATH ?? '/feed.xml', () => ({ pong: true }));

for (const kind of ['sail', 'motor']) app.get(`/kinds/${kind}`, () => ({ kind }));

app.listen({ port: Number(process.env.PORT ?? 3000), hostname: '127.0.0.1' });
await app.modules;
