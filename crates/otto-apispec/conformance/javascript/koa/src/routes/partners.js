import Router from '@koa/router';

import { login } from '../auth.js';

const router = new Router({ host: 'partners.example', prefix: '/partner' });

router.get('/rates', (ctx) => {
  ctx.body = { rate: 3.5 };
});
router.use('/private', login);
router.get('/private/contracts', (ctx) => {
  ctx.body = ['c1'];
});

export default router;
