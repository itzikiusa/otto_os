import multer from '@koa/multer';
import Router from '@koa/router';

import { login } from '../auth.js';

const upload = multer();
const book = { id: 1, title: 'Waves', price: 7.5, read: false, tags: ['sea'] };

const books = new Router();

books.param('bookId', (id, ctx, next) => {
  if (id === '0') return ctx.throw(404, 'no such book');
  ctx.state.book = { ...book, id: Number(id) };
  return next();
});

books
  .get('/', (ctx) => {
    const { limit = '10', tag } = ctx.query;
    ctx.body = { books: Array(Math.min(Number(limit), 2)).fill(book), tag };
  })
  .post('/', login, (ctx) => {
    const { title, price = 1.5 } = ctx.request.body;
    ctx.assert(title, 400, 'title needed');
    ctx.status = 201;
    ctx.body = { ...book, id: 2, title, price };
  })
  .get('book', '/:bookId', (ctx) => {
    ctx.body = ctx.state.book;
  })
  .patch('/:bookId', async (ctx) => {
    const { title } = ctx.request.body;
    ctx.body = { ...ctx.state.book, title };
  })
  .delete('/:bookId', login, (ctx) => {
    ctx.status = 204;
  })
  .put('/:bookId/cover', upload.single('cover'), (ctx) => {
    ctx.body = { name: ctx.file.originalname, note: ctx.request.body.note };
  });

const readers = new Router({ prefix: '/readers' });
readers.get('/', (ctx) => {
  ctx.body = [{ name: 'Kim' }];
});
readers.post('/', (ctx) => {
  ctx.body = { name: ctx.request.body.name };
});

const loans = new Router();
loans.get('/', (ctx) => {
  ctx.body = { reader: ctx.params.reader, loans: [] };
});
readers.use('/:reader/loans', loans.routes());

export const apiRouter = new Router({ prefix: '/api/v:version' });
apiRouter.use('/books', books.routes(), books.allowedMethods());
apiRouter.use(readers.routes());
