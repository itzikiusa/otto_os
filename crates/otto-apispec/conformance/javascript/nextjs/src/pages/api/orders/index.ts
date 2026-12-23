import type { NextApiRequest, NextApiResponse } from 'next';

type Order = { guest: string; prints: number };

export default function handler(req: NextApiRequest, res: NextApiResponse<Order | Order[]>) {
  if (req.method === 'POST') {
    const { guest, prints } = req.body;
    res.status(201).json({ guest, prints: Number(prints) });
  } else if (req.method === 'GET') {
    res.status(200).json([{ guest: 'Kim', prints: 2 }]);
  } else {
    res.setHeader('Allow', ['GET', 'POST']);
    res.status(405).end();
  }
}
