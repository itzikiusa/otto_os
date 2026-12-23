import { createController } from 'remix/router';

import { routes } from '../routes.ts';

export default createController(routes.contact, {
  actions: {
    index: () => new Response('<form method="POST"></form>', { headers: { 'Content-Type': 'text/html' } }),
    action(context) {
      const message = context.get(FormData).get('message');
      return Response.json({ message });
    },
  },
});
