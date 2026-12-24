import express from 'express';

const readings = express.Router({ mergeParams: true });

readings.param('readingId', (_req, _res, next) => next());

readings.get('/', (req, res) => {
  res.json({ station: (req.params as Record<string, string>).stationId, from: req.query['from'], to: req.query.to });
});
readings.patch('/:readingId', (req, res) => {
  res.json({ value: req.body?.value, unit: req.body?.unit });
});

export default readings;
