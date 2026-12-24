const errors = require('restify-errors');

const { login } = require('../auth');

const parcel = { id: 1, label: 'Books', weight: 2.5, sent: false, stops: ['A'] };

exports.applyRoutes = function applyRoutes(server, prefix) {
  server.get(prefix, async (req, res) => {
    const { limit = '10', stop } = req.query;
    res.send({ parcels: Array(Math.min(Number(limit), 2)).fill(parcel), stop });
  });
  server.post(prefix, login, async (req, res) => {
    const { label, weight = 1.5 } = req.body;
    if (!label) throw new errors.BadRequestError('label needed');
    res.send(201, { ...parcel, id: 2, label, weight });
  });
  server.get(`${prefix}/:id`, async (req, res) => {
    if (req.params.id === '0') throw new errors.NotFoundError('no such parcel');
    res.json({ ...parcel, id: Number(req.params.id) });
  });
  server.patch(`${prefix}/:id`, async (req, res) => {
    res.json({ ...parcel, label: req.body.label });
  });
  server.del(prefix + '/:id', login, async (req, res) => {
    res.send(204);
  });
  server.put(prefix + '/:id/photo', async (req, res) => {
    res.send({ name: req.files.photo.name, note: req.body.note });
  });
};
