'use strict';

const params = (request) => request.params;

module.exports = [
  { method: 'GET', path: '/book/{id}/cover', handler: params },
  { method: 'GET', path: '/file.{ext}', handler: params },
  { method: 'GET', path: '/album/{album}/{song?}', handler: params },
  { method: 'GET', path: '/a{param?}/b', handler: params },
  { method: 'GET', path: '/person/{name*2}', handler: params },
  { method: 'GET', path: '/documents/{rest*}', handler: params },
  { method: ['PUT', 'POST'], path: '/echo', handler: (request) => ({ method: request.method }) },
  { method: '*', path: '/any', handler: (request) => ({ method: request.method }) },
  { method: 'OPTIONS', path: '/probe', handler: (request, h) => h.response().code(204) },
  { method: 'GET', path: '/old', handler: (request, h) => h.redirect('/').permanent() },
  { method: 'GET', path: '/export', handler: (request, h) => h.response('id\n1\n').type('text/csv') },
  { method: 'GET', path: '/inner', options: { isInternal: true }, handler: () => 'only from inside' },
  { method: 'GET', path: '/logo', handler: { file: 'logo.txt' } },
  { method: 'GET', path: '/assets/{param*}', handler: { directory: { path: '.', redirectToSlash: true } } },
];
