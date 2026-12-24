import type { Middleware } from 'remix/router';

export function requireLogin(): Middleware {
  return (context, next) => {
    if (context.headers.get('Authorization') !== 'Bearer letmein') {
      return Response.json({ error: 'login needed' }, { status: 401, headers: { 'WWW-Authenticate': 'Bearer' } });
    }
    return next();
  };
}

export function requireKey(): Middleware {
  return (context, next) => {
    if (context.headers.get('X-Api-Key') !== 'letmein') return new Response('key needed', { status: 401 });
    return next();
  };
}
