import { createController } from 'remix/router';

import { routes } from '../routes.ts';

export default createController(routes, {
  actions: {
    home: () => new Response('<h1>Records</h1>', { headers: { 'Content-Type': 'text/html' } }),
    health: () => new Response('ok'),
    search({ url }) {
      return Response.json({ q: url.searchParams.get('q'), page: Number(url.searchParams.get('page') ?? 1) });
    },
    docs: ({ params }) => Response.json({ version: params.version ?? 'latest', category: params.category, slug: params.slug }),
    files: ({ params }) => Response.json({ path: params.path }),
    picture: ({ params }) => Response.json({ name: params.name, format: params.format }),
    partner: () => Response.json({ rate: 3.5 }),
  },
});
