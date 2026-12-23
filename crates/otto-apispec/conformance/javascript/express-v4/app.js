'use strict';

const fs = require('fs');
const express = require('express');
const cookieParser = require('cookie-parser');
const config = require('./config');
const auth = require('./middleware/auth');

const app = express();

app.use(express.json());
app.use(cookieParser());
app.use(express.static('public'));

app.engine('html', (file, options, done) => fs.readFile(file, 'utf8', done));
app.set('view engine', 'html');

app.get('/', function (req, res) {
  res.render('index');
});
app.get('/status', (req, res) => res.status(200).json({ up: true }));

// Express 4 path strings: optional character group, optional parameter, wildcard, pattern.
app.get('/recipes/:slug/:lang?', (req, res) => res.json(req.params));
app.get('/raw/*', (req, res) => res.send(req.params[0]));
app.get('/batches/:batch(\\d+)', (req, res) => res.json({ batch: req.params.batch }));
app.get(/^\/tins\/(\w+)$/, (req, res) => res.json(req.params));

require('./routes')(app);

app.use(config.prefix + '/shelves', require('./routes/shelves'));
app.use(config.prefix, auth.required, require('./routes/items').router);
app.use('/hooks', express.Router().post('/stock', express.raw({ type: '*/*' }), (req, res) => res.end()));

['get', 'delete'].forEach((verb) => {
  app[verb]('/drafts/:draftId', (req, res) => res.json({ verb }));
});

app.post(process.env.APP_HOOK_PATH, (req, res) => res.sendStatus(204));

module.exports = app;
