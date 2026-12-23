import type { NextApiRequest, NextApiResponse } from 'next';

// Answers every method.
export default (req: NextApiRequest, res: NextApiResponse) => {
  res.status(200).json({ path: req.query.path });
};
