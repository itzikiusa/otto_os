import { json } from '@remix-run/node';

export function requireLogin(request: Request) {
  if (request.headers.get('Authorization') !== 'Bearer letmein') {
    throw json({ error: 'login needed' }, { status: 401, headers: { 'WWW-Authenticate': 'Bearer' } });
  }
}

export function requireKey(request: Request) {
  if (request.headers.get('X-Api-Key') !== 'letmein') throw new Response('key needed', { status: 401 });
}
