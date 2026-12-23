const { createServer } = require('./app');

const server = createServer();
server.listen(process.env.PORT || 8080, () => {
  console.log('%s listening at %s', server.name, server.url);
});
