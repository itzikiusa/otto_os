import type { NextApiRequest, NextApiResponse } from 'next';

import { client } from '../../../lib/clients';

export default function handler(req: NextApiRequest, res: NextApiResponse) {
  if (req.method === 'DELETE') {
    if (req.headers.authorization !== 'Bearer letmein') return res.status(401).json({ error: 'login' });
    return res.status(204).end();
  }
  if (req.method !== 'GET') return res.status(405).end();
  return res.status(200).json({ ...client, id: Number(req.query.id) });
}
