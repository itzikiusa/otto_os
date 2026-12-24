exports.create = (req, res) => {
  const user = { email: req.body.email, name: req.body.name };
  res.status(201).json(user);
};

exports.show = async (req, res, next) => {
  try {
    res.json({ id: req.params.userId, email: 'a@example.test' });
  } catch (err) {
    next(err);
  }
};

exports.update = (req, res) => res.json({ ...req.body, id: req.params.userId });
exports.avatar = (req, res) => res.sendFile('/dev/null');
