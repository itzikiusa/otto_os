import type { ActionFunctionArgs } from '@remix-run/node';

import { requireKey } from '~/utils/login.server';

export async function action({ request }: ActionFunctionArgs) {
  if (request.method !== 'DELETE') return new Response(null, { status: 405 });
  requireKey(request);
  return new Response(null, { status: 204 });
}
