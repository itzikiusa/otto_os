import type { Request, Response } from 'express';

export interface Station {
  id: string;
  name: string;
  position: { lat: number; lon: number };
  active?: boolean;
}

interface StationInput {
  name: string;
  position: Station['position'];
}

export class StationController {
  list = (req: Request, res: Response<Station[]>) => {
    const limit = Number(req.query.limit ?? 20);
    const { region } = req.query;
    res.set('X-Region', String(region)).json(([{ id: 's1', name: 'Pier', position: { lat: 1.5, lon: 2.5 }, active: true }] as Station[]).slice(0, limit));
  };

  create(req: Request<object, Station, StationInput>, res: Response<Station>) {
    const { name, position } = req.body ?? {};
    res.status(201).json({ id: 's1', name, position });
  }

  show(req: Request<{ stationId: string }>, res: Response<Station | { error: string }>) {
    if (req.params.stationId === '0') {
      res.status(404).json({ error: 'no such station' });
      return;
    }
    res.json({ id: req.params.stationId, name: 'Pier', position: { lat: 0, lon: 0 } });
  }

  async remove(_req: Request, res: Response) {
    res.sendStatus(204);
  }
}
