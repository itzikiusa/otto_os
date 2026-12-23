import { error, json } from '@sveltejs/kit';

import { food } from '#lib/foods.ts';
import { requireLogin } from '#lib/login.ts';
import type { RequestHandler } from './$types';

export const GET: RequestHandler = ({ params }) => {
  if (params.id === 0) error(404, 'no such food');
  return json({ ...food, id: params.id });
};

export const PATCH: RequestHandler = async ({ params, request }) => {
  const { name } = (await request.json()) as { name: string };
  return json({ ...food, id: params.id, name });
};

export async function DELETE(event) {
  requireLogin(event);
  return new Response(null, { status: 204 });
}
