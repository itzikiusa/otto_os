'use strict';

const { init } = require('./server');

init().then((server) => server.start());
