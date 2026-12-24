'use strict';

const users = require('../controllers/users');

module.exports = (app) => {
  app.post('/users', users.create);
  app.route('/users/:userId').get(users.show).put(users.update);
  app.all('/users/:userId/avatar', users.avatar);
};
