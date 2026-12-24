import type { NextApiRequest, NextApiResponse } from 'next';

export default async function order(req: NextApiRequest, res: NextApiResponse) {
  const { orderId } = req.query;
  switch (req.method) {
    case 'GET':
      return res.json({ id: orderId });
    case 'DELETE':
      return res.status(204).end();
    default:
      return res.status(405).json({ error: 'not allowed' });
  }
}
