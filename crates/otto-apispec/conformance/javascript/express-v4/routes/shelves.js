const router = require('express').Router();
const { body, query } = require('express-validator');

router
  .get('/', query('empty').isBoolean().optional(), (req, res) => {
    res.json([{ id: 1, label: req.query.label, empty: false }]);
  })
  .post('/', body('label').isString(), (req, res) => {
    const { label, depth = 30 } = req.body;
    if (!label) return res.status(422).json({ message: 'label is needed' });
    return res.status(201).json({ id: 2, label, depth });
  });

module.exports = router;
