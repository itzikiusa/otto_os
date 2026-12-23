'use strict';

exports.plugin = {
  name: 'tides',
  register(server, options) {
    server.route({ method: 'GET', path: '/{day}', handler: (request) => ({ day: request.params.day, high: 2.5, unit: options.unit }) });
  },
};
