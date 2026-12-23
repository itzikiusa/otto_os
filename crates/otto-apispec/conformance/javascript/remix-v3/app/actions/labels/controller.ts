import { createController } from 'remix/router';

import { routes } from '../../routes.ts';

export default createController(routes.labels, {
  actions: {
    index: () => Response.json([{ id: 1 }]),
    show: ({ params }) => Response.json({ id: params.labelId }),
  },
});
