import type { NextFunction, Request, Response } from 'express';

export function requireLogin(req: Request, res: Response, next: NextFunction): void {
  if (req.get('Authorization') !== 'Bearer letmein') {
    res.set('WWW-Authenticate', 'Bearer').status(401).json({ error: 'login needed' });
    return;
  }
  next();
}
