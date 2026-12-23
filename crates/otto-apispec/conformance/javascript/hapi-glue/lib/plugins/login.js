'use strict';

const Boom = require('@hapi/boom');

exports.plugin = {
  name: 'login',
  register(server) {
    server.auth.scheme('bearer', () => ({
      authenticate(request, h) {
        if (request.headers.authorization !== 'Bearer letmein') throw Boom.unauthorized(null, 'Bearer');
        return h.authenticated({ credentials: { user: 'kim' } });
      },
    }));
    server.auth.strategy('login', 'bearer');
  },
};
