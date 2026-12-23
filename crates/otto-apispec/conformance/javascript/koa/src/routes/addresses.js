import Router, { createParameterValidationMiddleware } from '@koa/router';

export const addresses = new Router();

addresses.get('/:category/shelf/:title', (ctx) => {
  ctx.body = { category: ctx.params.category, title: ctx.params.title };
});
addresses.get('/reader{/:id}', (ctx) => {
  ctx.body = { id: ctx.params.id || 'all' };
});
addresses.get('/files/*path', (ctx) => {
  ctx.body = { path: ctx.params.path };
});
addresses.get('/range/:from-:to', (ctx) => {
  ctx.body = ctx.params;
});
addresses.get(['/hours', '/opening'], (ctx) => {
  ctx.body = { open: true };
});
addresses.get(/^\/isbn\/(\d+)$/, (ctx) => {
  ctx.body = { isbn: ctx.params[0] };
});
addresses.get('/role/:id', createParameterValidationMiddleware('id', /^[0-9a-f-]+$/), (ctx) => {
  ctx.body = { role: ctx.params.id };
});

const echo = (ctx) => {
  ctx.body = { method: ctx.method };
};
addresses.all('/any', echo);
addresses.register('/echo', ['POST', 'PUT'], echo);
addresses.head('/probe', (ctx) => {
  ctx.status = 200;
});
addresses.options('/probe', (ctx) => {
  ctx.status = 204;
});
addresses.purge('/cache/:key', (ctx) => {
  ctx.body = { message: 'Cache cleared' };
});
addresses.del('/drafts/:id', (ctx) => {
  ctx.status = 204;
});
addresses.redirect('/old', '/', 301);
addresses.get('/export', (ctx) => {
  ctx.set('Content-Type', 'text/csv');
  ctx.body = 'id\n1\n';
});
