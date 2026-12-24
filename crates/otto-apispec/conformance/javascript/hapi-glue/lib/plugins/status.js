'use strict';

exports.plugin = {
  name: 'status',
  register: (server) => server.route({ method: 'GET', path: '/status', handler: () => ({ open: true }) }),
};
