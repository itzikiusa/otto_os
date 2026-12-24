import { json, type ActionFunctionArgs, type LoaderFunctionArgs } from '@remix-run/node';

import { concert } from '~/utils/concerts.server';
import { requireLogin } from '~/utils/login.server';

export const loader = async ({ params }: LoaderFunctionArgs) => {
  if (params.id === '0') throw json({ error: 'no such concert' }, { status: 404 });
  return json({ ...concert, id: Number(params.id) });
};

export const action = async ({ request, params }: ActionFunctionArgs) => {
  switch (request.method) {
    case 'PATCH': {
      const { title } = (await request.json()) as { title: string };
      return json({ ...concert, id: Number(params.id), title });
    }
    case 'DELETE': {
      requireLogin(request);
      return new Response(null, { status: 204 });
    }
    default:
      return json({ message: 'Method not allowed' }, { status: 405 });
  }
};
