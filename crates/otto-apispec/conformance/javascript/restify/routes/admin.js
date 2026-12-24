const { apiKey } = require('../auth');

module.exports = (server) => {
  server.del('/admin/cache/:region', apiKey, async (req, res) => {
    res.send(204);
  });
  server.get('/admin/session', apiKey, async (req, res) => {
    res.send({ trace: req.header('X-Trace-Id', 'none') });
  });
  server.post('/admin/orders', async (req, res) => {
    res.send({ guest: req.body.guest });
  });
};
