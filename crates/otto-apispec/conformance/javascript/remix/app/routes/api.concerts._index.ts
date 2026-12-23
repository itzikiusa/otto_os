import { json, type ActionFunctionArgs, type LoaderFunctionArgs } from '@remix-run/node';
import { z } from 'zod';

import { concert } from '~/utils/concerts.server';
import { requireLogin } from '~/utils/login.server';

const NewConcert = z.object({
  title: z.string().min(1),
  price: z.number().optional(),
  hall: z.enum(['large', 'small']).default('large'),
});

export async function loader({ request }: LoaderFunctionArgs) {
  const url = new URL(request.url);
  const limit = Number(url.searchParams.get('limit') ?? 10);
  return json({ concerts: Array(Math.min(limit, 2)).fill(concert), tag: url.searchParams.get('tag') });
}

export async function action({ request }: ActionFunctionArgs) {
  if (request.method !== 'POST') return json({ message: 'Method not allowed' }, 405);
  requireLogin(request);
  const parsed = NewConcert.safeParse(await request.json().catch(() => null));
  if (!parsed.success) return json({ error: 'bad concert' }, 400);
  const { title, price = 1.5, hall } = parsed.data;
  return json({ ...concert, id: 2, title, price, hall }, 201);
}
