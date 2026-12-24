'use strict';

module.exports = {
  server: {
    port: process.env.PORT || 0,
    host: '127.0.0.1',
  },
  register: {
    plugins: [
      { plugin: './plugins/login' },
      { plugin: './plugins/berths', routes: { prefix: '/berths' } },
      { plugin: './plugins/tides', options: { unit: 'm' }, routes: { prefix: '/tides' } },
      './plugins/status',
      { plugin: { name: 'hook', register: (server) => server.route({ method: 'POST', path: process.env.APP_HOOK_PATH, handler: (request, h) => h.response().code(204) }) } },
    ],
  },
};
