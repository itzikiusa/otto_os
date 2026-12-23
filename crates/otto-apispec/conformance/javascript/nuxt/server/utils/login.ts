import type { H3Event } from 'h3';

export function requireLogin(event: H3Event) {
  if (getHeader(event, 'authorization') !== 'Bearer letmein') {
    throw createError({ statusCode: 401, statusMessage: 'login needed' });
  }
}
