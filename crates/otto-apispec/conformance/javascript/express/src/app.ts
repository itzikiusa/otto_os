import express, { type Express, type NextFunction, type Request, type Response } from 'express';

import * as buoys from './buoys/router.ts';
import legacy from './legacy.ts';
import { requireLogin } from './login.ts';
import { API_ROOT, paths } from './paths.ts';
import { StationController } from './stations/controller.ts';
import { stationRoutes } from './stations/routes.ts';

export function createApp(): Express {
  const app = express();
  app.use(express.json());
  app.use(express.urlencoded({ extended: false }));
  app.use('/assets', express.static('public'));

  app.get('/', (_req, res) => res.send('tides'));
  app.get(paths.health, (_req, res) => {
    res.type('text/plain').send('ok');
  });
  app.all('/echo', (req, res) => res.json({ method: req.method }));
  app.head('/probe', (_req, res) => res.sendStatus(204));
  app.options('/probe', (_req, res) => res.sendStatus(204));

  // Several paths for one handler.
  app.get(['/tides', '/tide-tables'], (_req, res) => res.json([{ at: '06:12', height: 1.4 }]));

  // Optional part, named wildcard, two parameters in one segment.
  app.get('/charts/:chart{.:format}', (req, res) => res.json(req.params));
  app.get('/docs{/:page}', (req, res) => res.json(req.params));
  app.get('/files/*filepath', (req, res) => res.json(req.params));
  app.get('/ferries/:from-:to', (req, res) => res.json(req.params));

  // A regular expression has no OpenAPI form.
  app.get(/^\/depth\/(\d+)m$/, (req, res) => res.json(req.params));

  app
    .route('/alerts/:alertId')
    .get((req, res) => res.json({ id: req.params.alertId }))
    .put(requireLogin, (req, res) => res.status(202).json(req.body))
    .delete(requireLogin, (_req, res) => res.sendStatus(204));

  app.use(API_ROOT, stationRoutes(new StationController()));
  app.use(`${API_ROOT}/buoys`, buoys.router);
  app.use(['/v0', '/legacy'], legacy);

  const admin = express();
  admin.use(requireLogin);
  admin.post('/reindex', (_req, res) => res.status(202).end());
  app.use('/admin', admin);

  for (const name of ['wind', 'swell'] as const) {
    app.get(`/feeds/${name}`, (_req, res) => res.json({ name }));
  }

  app.get(process.env.FEED_PATH ?? '/feed.xml', (_req, res) => res.sendStatus(204));
  app.post(process.env.APP_HOOK_PATH!, (_req, res) => res.sendStatus(204));

  app.get('/moved', (_req, res) => res.redirect(301, '/'));

  app.use((_req, res) => res.status(404).json({ error: 'not found' }));
  app.use((err: Error, _req: Request, res: Response, _next: NextFunction) => {
    res.status(500).json({ error: err.message });
  });
  return app;
}
