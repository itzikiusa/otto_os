import { createController } from 'remix/router';

import { requireKey } from '../middleware/login.ts';
import { routes } from '../routes.ts';

export default createController(routes.staff, {
  middleware: [requireKey()],
  actions: {
    session({ headers }) {
      const cookies = headers.get('Cookie') ?? '';
      return Response.json({ theme: /theme=(\w+)/.exec(cookies)?.[1], trace: headers.get('X-Trace-Id') ?? 'none' });
    },
    dropCache: () => new Response(null, { status: 204 }),
  },
});
