'use strict';

const Boom = require('@hapi/boom');
const Joi = require('joi');

const bed = { id: 1, name: 'North', width: 2.5, heated: false, tags: ['sun'] };

const bedSchema = Joi.object({
  id: Joi.number().integer(),
  name: Joi.string(),
  width: Joi.number(),
  heated: Joi.boolean(),
  tags: Joi.array().items(Joi.string()),
}).label('Bed');

const list = {
  method: 'GET',
  path: '/beds',
  options: {
    description: 'All beds',
    validate: { query: Joi.object({ limit: Joi.number().integer().default(10), tag: Joi.string() }) },
    response: { schema: Joi.object({ beds: Joi.array().items(bedSchema), tag: Joi.string() }) },
  },
  handler: (request) => ({ beds: Array(Math.min(request.query.limit, 2)).fill(bed), tag: request.query.tag }),
};

module.exports = {
  name: 'beds',
  version: '1.0.0',
  register: async function (server) {
    server.route(list);
    server.route({
      method: 'POST',
      path: '/beds',
      options: {
        auth: 'login',
        validate: { payload: Joi.object({ name: Joi.string().required(), width: Joi.number(), soil: Joi.string().valid('sand', 'clay') }) },
      },
      handler: (request, h) => {
        const { name, width, soil } = request.payload;
        return h.made({ ...bed, id: 2, name, width: width ?? 1.5, soil });
      },
    });
    server.route([
      {
        method: 'GET',
        path: '/beds/{id}',
        options: { validate: { params: Joi.object({ id: Joi.number().integer().required() }) } },
        handler: (request) => {
          if (request.params.id === 0) throw Boom.notFound('no such bed');
          return { ...bed, id: request.params.id };
        },
      },
      {
        method: 'DELETE',
        path: '/beds/{id}',
        options: { auth: { strategy: 'login', scope: ['grower'] } },
        handler: (request, h) => h.response().code(204),
      },
      {
        method: 'PATCH',
        path: '/beds/{id}',
        // Options may also come from a function.
        options: (srv) => ({ notes: srv.info.protocol, handler: (request) => ({ ...bed, name: request.payload.name }) }),
      },
      {
        method: 'PUT',
        path: '/beds/{id}/photo',
        options: { payload: { multipart: { output: 'annotated' }, parse: true } },
        handler: (request) => ({ name: request.payload.photo.filename, note: request.payload.note }),
      },
    ]);
  },
};
