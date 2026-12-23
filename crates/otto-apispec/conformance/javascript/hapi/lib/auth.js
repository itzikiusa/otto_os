'use strict';

const Boom = require('@hapi/boom');

exports.bearerScheme = () => ({
  authenticate(request, h) {
    if (request.headers.authorization !== 'Bearer letmein') {
      throw Boom.unauthorized(null, 'Bearer');
    }
    return h.authenticated({ credentials: { user: 'kim', scope: ['grower'] } });
  },
});

exports.keyScheme = () => ({
  authenticate(request, h) {
    if (request.headers['x-api-key'] !== 'letmein') {
      throw Boom.unauthorized('key needed');
    }
    return h.authenticated({ credentials: { user: 'staff' } });
  },
});
