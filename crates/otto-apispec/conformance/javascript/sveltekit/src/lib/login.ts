import { error, type RequestEvent } from '@sveltejs/kit';

export function requireLogin({ request }: RequestEvent) {
  if (request.headers.get('authorization') !== 'Bearer letmein') error(401, 'login needed');
}
