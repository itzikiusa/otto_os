import { formData } from 'remix/middleware/form-data';
import { redirect } from 'remix/response/redirect';
import { createRouter, type RouteBuilder } from 'remix/router';

import albums from './actions/albums/controller.ts';
import contact from './actions/contact.ts';
import labels from './actions/labels/controller.ts';
import profile from './actions/profile.ts';
import root from './actions/controller.ts';
import songs from './actions/albums/songs.ts';
import staff from './actions/staff.ts';
import { routes } from './routes.ts';

function installClub(club: RouteBuilder) {
  club.get('/events', () => Response.json([{ name: 'Listening night' }]));
  club.post('/events/:eventId/guests', async ({ request, params }) => {
    const { guest } = await request.json();
    return Response.json({ event: params.eventId, guest });
  });
}

export function createAppRouter(matcher?: any) {
  const router = createRouter({ matcher, middleware: [formData()] });

  router.map(routes, root);
  router.map(routes.api.albums, albums);
  router.map(routes.api.albums.songs, songs);
  router.map(routes.api.profile, profile);
  router.map(routes.labels, labels);
  router.map(routes.contact, contact);
  router.map(routes.staff, staff);
  router.map(routes.probe, { actions: { head: () => new Response(null), options: () => new Response(null, { status: 204 }) } });

  router.mount('/clubs/:clubId', installClub);
  router.get('/old', () => redirect('/', 301));
  router.route('ANY', '/any', ({ method }) => Response.json({ method }));
  router.post(process.env.APP_HOOK_PATH!, () => new Response(null, { status: 204 }));
  router.get(process.env.FEED_PATH ?? '/feed.xml', () => Response.json({ pong: true }));
  for (const kind of ['vinyl', 'tape']) {
    router.get(`/kinds/${kind}`, () => Response.json({ kind }));
  }
  return router;
}
