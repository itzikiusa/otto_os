import { json } from '@sveltejs/kit';
import { z } from 'zod';

import { food } from '#lib/foods.ts';
import { requireLogin } from '#lib/login.ts';
import type { RequestHandler } from './$types';

const NewFood = z.object({ name: z.string().min(1), price: z.number().optional(), unit: z.enum(['kg', 'piece']).default('kg') });

export const GET: RequestHandler = ({ url }) => {
  const limit = Number(url.searchParams.get('limit') ?? '10');
  const tag = url.searchParams.get('tag');
  return json({ foods: Array(Math.min(limit, 2)).fill(food), tag });
};

export const POST: RequestHandler = async (event) => {
  requireLogin(event);
  const parsed = NewFood.safeParse(await event.request.json().catch(() => null));
  if (!parsed.success) return json({ error: 'bad food' }, { status: 400 });
  const { name, price = 1.5, unit } = parsed.data;
  return json({ ...food, id: 2, name, price, unit }, { status: 201 });
};
