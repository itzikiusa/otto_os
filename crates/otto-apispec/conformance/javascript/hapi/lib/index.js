'use strict';

const { init } = require('./server');

init()
  .then((server) => server.start())
  .catch((err) => {
    console.error(err);
    process.exit(1);
  });
