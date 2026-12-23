'use strict';

const Joi = require('joi');

const berth = { id: 1, length: 12.5, free: true };

exports.plugin = {
  name: 'berths',
  dependencies: 'login',
  register(server) {
    server.validator(Joi);
    // What a route of this plugin says under "rules" becomes its configuration.
    server.rules(
      (rules) => ({
        auth: rules.staff ? 'login' : false,
        ...(rules.takes ? { validate: { payload: Joi.object({ length: Joi.number().required(), name: Joi.string() }) } } : {}),
      }),
      { validate: { schema: { staff: Joi.boolean(), takes: Joi.boolean() } } },
    );
    server.route([
      { method: 'GET', path: '/', rules: { staff: false }, handler: () => [berth] },
      { method: 'POST', path: '/', rules: { staff: true, takes: true }, handler: (request, h) => h.response({ ...berth, id: 2, length: request.payload.length }).code(201) },
      { method: 'DELETE', path: '/{id}', rules: { staff: true }, handler: (request, h) => h.response().code(204) },
    ]);
  },
};
