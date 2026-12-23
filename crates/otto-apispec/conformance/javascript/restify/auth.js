const errors = require('restify-errors');

exports.login = function login(req, res, next) {
  if (req.header('Authorization') !== 'Bearer letmein') {
    return next(new errors.UnauthorizedError('login needed'));
  }
  return next();
};

exports.apiKey = async (req, res) => {
  if (req.headers['x-api-key'] !== 'letmein') throw new errors.UnauthorizedError('key needed');
};
