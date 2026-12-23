import { Router } from 'express';
import multer from 'multer';

import { requireLogin } from '../login.ts';
import { paths } from '../paths.ts';
import type { StationController } from './controller.ts';
import readings from './readings.ts';

const upload = multer({ storage: multer.memoryStorage() });

export function stationRoutes(controller: StationController): Router {
  const router = Router();
  router.get(paths.stations.all, controller.list);
  router.post(paths.stations.all, requireLogin, controller.create.bind(controller));
  router.get(paths.stations.one, controller.show);
  router.delete(paths.stations.one, [requireLogin], controller.remove);
  router.post(paths.stations.one + '/photo', upload.single('photo'), (req, res) => {
    res.status(201).json({ name: req.file?.originalname, caption: req.body?.caption });
  });
  router.use(`${paths.stations.one}/readings`, readings);
  return router;
}
