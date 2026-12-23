import { Router } from 'express';

const legacy = Router({ caseSensitive: true, strict: true });
legacy.get('/tide', (_req, res) => {
  res.json({});
});

export default legacy;
