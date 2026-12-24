import * as s from 'remix/data-schema';
import { createController } from 'remix/router';

import { requireLogin } from '../../middleware/login.ts';
import { routes } from '../../routes.ts';

const album = { id: 1, title: 'Waves', price: 12.5, sold: false, tags: ['sea'] };

const NewAlbum = s.object({ title: s.string(), price: s.optional(s.number()) });

export default createController(routes.api.albums, {
  actions: {
    index({ url }) {
      const limit = Number(url.searchParams.get('limit') ?? 10);
      return Response.json({ albums: Array(Math.min(limit, 2)).fill(album), tag: url.searchParams.get('tag') });
    },
    show({ params }) {
      if (params.id === '0') return Response.json({ error: 'no such album' }, { status: 404 });
      return Response.json({ ...album, id: Number(params.id) });
    },
    create: {
      middleware: [requireLogin()],
      async handler({ request }) {
        const parsed = s.parseSafe(NewAlbum, await request.json().catch(() => null));
        if (!parsed.success) return Response.json({ error: 'bad album' }, { status: 400 });
        return Response.json({ ...album, id: 2, title: parsed.value.title, price: parsed.value.price ?? 1.5 }, { status: 201 });
      },
    },
    async update({ request, params }) {
      const { title } = await request.json();
      return Response.json({ ...album, id: Number(params.id), title });
    },
    async rename({ request }) {
      const { title }: { title: string } = await request.json();
      return Response.json({ title });
    },
    destroy: {
      middleware: [requireLogin()],
      handler: () => new Response(null, { status: 204 }),
    },
    cover(context) {
      const form = context.get(FormData);
      const cover = form.get('cover') as File;
      return Response.json({ name: cover.name, note: form.get('note') });
    },
  },
});
