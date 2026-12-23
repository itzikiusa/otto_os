'use strict';

const Path = require('path');

const Hapi = require('@hapi/hapi');
const Inert = require('@hapi/inert');

const addresses = require('./routes/addresses');
const beds = require('./plugins/beds');
const reports = require('./plugins/reports');
const partners = require('./plugins/partners');
const { bearerScheme, keyScheme } = require('./auth');

const API = '/api';

exports.init = async () => {
  const server = Hapi.server({ port: process.env.PORT || 0, host: '127.0.0.1', routes: { files: { relativeTo: Path.join(__dirname, '..', 'public') } } });

  await server.register(Inert);
  server.auth.scheme('bearer', bearerScheme);
  server.auth.scheme('key', keyScheme);
  server.auth.strategy('login', 'bearer');
  server.auth.strategy('staff', 'key');
  // Every route that does not say otherwise.
  server.auth.default('staff');

  server.decorate('handler', 'fixed', (route, options) => () => options.value);
  server.decorate('toolkit', 'made', function (value) {
    return this.response(value).code(201);
  });

  server.route({ method: 'GET', path: '/', handler: (request, h) => h.response('<h1>Greenhouse</h1>').type('text/html') });
  server.route({ method: 'GET', path: '/healthz', options: { auth: false, tags: ['system'] }, handler: () => 'ok' });
  server.route(addresses);
  server.route({ method: 'GET', path: '/fixed', handler: { fixed: { value: { fixed: true } } } });

  await server.register(beds, { routes: { prefix: `${API}/v1` } });
  await server.register({ plugin: reports, options: { title: 'Week' }, routes: { prefix: '/reports' } });
  await server.register([{ plugin: partners, routes: { vhost: 'partners.example' } }]);

  server.route({ method: 'POST', path: process.env.APP_HOOK_PATH, handler: (request, h) => h.response().code(204) });
  server.route({ method: 'GET', path: process.env.FEED_PATH || '/feed.xml', handler: () => ({ pong: true }) });
  for (const kind of ['roses', 'herbs']) {
    server.route({ method: 'GET', path: '/kinds/' + kind, handler: () => ({ kind }) });
  }
  return server;
};
