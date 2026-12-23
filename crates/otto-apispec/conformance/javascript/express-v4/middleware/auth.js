exports.required = function required(req, res, next) {
  const header = req.headers.authorization || '';
  if (!header.startsWith('Bearer ')) {
    return res.status(401).set('WWW-Authenticate', 'Bearer').json({ message: 'login needed' });
  }
  return next();
};
