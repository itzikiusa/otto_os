import Router from '@koa/router';
import Koa from 'koa';

/** A whole application that is mounted below a path. */
export const mounted = new Koa();
const router = new Router();
router.get('/catalogue', (ctx) => {
  ctx.body = { pages: 12 };
});
mounted.use(router.routes());
