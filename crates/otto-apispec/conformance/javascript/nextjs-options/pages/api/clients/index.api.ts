import type { NextApiRequest, NextApiResponse } from 'next';

import { client } from '../../../lib/clients';
import { page } from './paging';

export default function handler(req: NextApiRequest, res: NextApiResponse) {
  switch (req.method) {
    case 'GET':
      return res.status(200).json({ clients: [client], page: page(req.query.page) });
    case 'POST': {
      const { name, open } = req.body;
      return res.status(201).json({ ...client, id: 2, name, open });
    }
    default:
      res.setHeader('Allow', 'GET, POST');
      return res.status(405).end();
  }
}
