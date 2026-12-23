'use strict';

module.exports = {
  name: 'partners',
  register(server) {
    server.route({ method: 'GET', path: '/rates', options: { auth: false }, handler: () => ({ rate: 3.5 }) });
  },
};
