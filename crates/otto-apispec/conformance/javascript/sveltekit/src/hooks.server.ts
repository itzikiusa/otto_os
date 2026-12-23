import type { Handle } from '@sveltejs/kit';

export const handle: Handle = async ({ event, resolve }) => {
  const { pathname } = event.url;
  // An address that is only known when the server runs.
  if (event.request.method === 'POST' && pathname === '/coop' + process.env.APP_HOOK_PATH) {
    return new Response(null, { status: 204 });
  }
  if (event.route.id?.startsWith('/api/(staff)') && event.request.headers.get('x-api-key') !== 'letmein') {
    return Response.json({ error: 'key needed' }, { status: 401 });
  }
  return resolve(event);
};
