import Router from '@koa/router';

import { apiKey } from '../auth.js';

export const adminRouter = new Router();

// Counts for every route of this router.
adminRouter.use(apiKey);
adminRouter.delete('/cache/:region', (ctx) => {
  ctx.status = 204;
});
adminRouter.get('/session', (ctx) => {
  ctx.body = { theme: ctx.cookies.get('theme'), trace: ctx.get('X-Trace-Id') || 'none' };
});
adminRouter.prefix('/admin');
