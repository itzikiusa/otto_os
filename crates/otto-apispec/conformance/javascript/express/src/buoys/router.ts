import { Router } from 'express';

import { requireLogin } from '../login.ts';

const r = Router();

r.use(requireLogin);
r.get('/', (req, res) => {
  const trace = req.headers['x-trace-id'];
  res.json({ trace });
});
r.get('/:buoyId', (req, res) => {
  res.json({ id: req.params.buoyId });
});

export { r as router };
