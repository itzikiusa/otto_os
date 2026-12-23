import { bodyParser } from '@koa/bodyparser';
import Router from '@koa/router';
import Koa from 'koa';
import mount from 'koa-mount';
import serve from 'koa-static';

import { adminRouter } from './routes/admin.js';
import { apiRouter } from './routes/api.js';
import { addresses } from './routes/addresses.js';
import partnerRouter from './routes/partners.js';
import { mounted } from './legacy.js';

export function createApp() {
  const app = new Koa();
  app.silent = true;
  app.use(bodyParser({ enableTypes: ['json', 'form'] }));

  const router = new Router();
  router.get('home', '/', (ctx) => {
    ctx.type = 'html';
    ctx.body = '<h1>Books</h1>';
  });
  router.get('/healthz', (ctx) => {
    ctx.body = 'ok';
  });
  router.post(process.env.APP_HOOK_PATH, (ctx) => {
    ctx.status = 204;
  });
  router.get(process.env.FEED_PATH ?? '/feed.xml', (ctx) => {
    ctx.body = { pong: true };
  });
  for (const kind of ['novels', 'poems']) {
    router.get(`/kinds/${kind}`, (ctx) => {
      ctx.body = { kind };
    });
  }

  app.use(router.routes()).use(router.allowedMethods());
  app.use(addresses.routes());
  app.use(apiRouter.routes());
  app.use(apiRouter.allowedMethods());
  app.use(adminRouter.middleware());
  app.use(partnerRouter.routes());
  app.use(mount('/legacy', mounted));
  app.use(mount('/assets', serve('public')));
  return app;
}
