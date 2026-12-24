'use strict';

const daily = {
  name: 'daily',
  register: (server) => {
    server.route({ method: 'GET', path: '/today', handler: () => ({ day: 1 }) });
  },
};

exports.plugin = {
  name: 'reports',
  register: async (server, options) => {
    server.route({ method: 'GET', path: '/', handler: () => ({ title: options.title }) });
    server.route({ method: 'DELETE', path: '/cache/{region}', handler: (request, h) => h.response().code(204) });
    server.route({
      method: 'GET',
      path: '/session',
      handler: (request) => ({ theme: request.state.theme, trace: request.headers['x-trace-id'] ?? 'none' }),
    });
    server.route({ method: 'POST', path: '/orders', options: { auth: false }, handler: (request) => ({ guest: request.payload.guest }) });
    await server.register(daily, { routes: { prefix: '/daily' } });
  },
};
