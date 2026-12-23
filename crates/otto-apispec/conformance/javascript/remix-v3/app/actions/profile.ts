import { createController } from 'remix/router';

import { routes } from '../routes.ts';

export default createController(routes.api.profile, {
  actions: {
    show: () => Response.json({ name: 'Kim' }),
    edit: () => new Response('a form'),
    async update({ request }) {
      const { name } = await request.json();
      return Response.json({ name });
    },
  },
});
