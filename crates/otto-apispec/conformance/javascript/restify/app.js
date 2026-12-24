const errors = require('restify-errors');
const restify = require('restify');

const parcels = require('./routes/parcels');
const setUpAdmin = require('./routes/admin');

const API = '/api';

function hello(req, res, next) {
  res.send({ hello: req.params.name });
  return next();
}

const ping = async (req, res) => {
  res.send({ pong: true });
};

exports.createServer = function createServer() {
  const server = restify.createServer({ name: 'depot', version: '1.0.0', ignoreTrailingSlash: true });

  server.pre(restify.plugins.pre.dedupeSlashes());
  server.use(restify.plugins.acceptParser(server.acceptable));
  server.use(restify.plugins.queryParser());
  server.use(restify.plugins.bodyParser());

  server.get('/', (req, res, next) => {
    res.sendRaw(200, '<h1>Depot</h1>', { 'Content-Type': 'text/html' });
    return next();
  });
  server.get('/healthz', ping);
  server.get('/hello/:name', hello);
  server.head('/hello/:name', hello);
  server.put({ name: 'greet', path: '/greet/:name' }, hello);
  server.get('/range/:from-:to', async (req, res) => {
    res.send(req.params);
  });
  server.get('/codes/:code(^[a-z]+$)', async (req, res) => {
    res.send({ code: req.params.code });
  });
  server.get('/documents/*', async (req, res) => {
    res.send({ rest: req.params['*'] });
  });
  server.opts('/probe', async (req, res) => {
    res.send(204);
  });

  // Several handlers, also as a list.
  server.get('/chain/:id', [
    function first(req, res, next) {
      req.count = Number(req.params.id);
      return next();
    },
    function second(req, res, next) {
      if (req.count === 0) return next(new errors.NotFoundError('nothing here'));
      res.send({ count: req.count });
      return next();
    },
  ]);

  // One address, two versions of the handler.
  server.get('/versioned/:name', restify.plugins.conditionalHandler([
    { version: '1.1.3', handler: hello },
    { version: '2.0.0', handler: ping },
  ]));

  server.get('/old', (req, res, next) => res.redirect(301, '/', next));
  server.get('/public/*', restify.plugins.serveStatic({ directory: './public', appendRequestPath: false }));
  server.get('/files/*', restify.plugins.serveStaticFiles('./public'));

  parcels.applyRoutes(server, API + '/v1/parcels');
  setUpAdmin(server);

  server.post(process.env.APP_HOOK_PATH, ping);
  server.get(process.env.FEED_PATH || '/feed.xml', ping);
  ['small', 'large'].forEach((size) => {
    server.get(`/sizes/${size}`, ping);
  });

  // Added and taken away again.
  server.rm(server.get('/retired', ping));
  return server;
};
