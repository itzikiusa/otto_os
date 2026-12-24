import { createController } from 'remix/router';

import { routes } from '../../routes.ts';

export default createController(routes.api.albums.songs, {
  actions: {
    index: ({ params }) => Response.json({ album: params.albumId, songs: [] }),
    view: ({ params }) => Response.json({ album: params.albumId, song: params.songId }),
  },
});
