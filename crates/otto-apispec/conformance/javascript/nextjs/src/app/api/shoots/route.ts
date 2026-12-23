import type { NextRequest } from 'next/server';
import { z } from 'zod';

import { withLogin } from '@/lib/auth';
import { shoot, type Shoot } from '@/lib/shoots';

const NewShoot = z.object({
  title: z.string().min(1),
  hours: z.number().optional(),
  kind: z.enum(['indoor', 'outdoor']).default('indoor'),
});

export async function GET(request: NextRequest) {
  const { searchParams } = request.nextUrl;
  const limit = Number(searchParams.get('limit') ?? 10);
  const tag = searchParams.get('tag');
  return Response.json({ shoots: Array<Shoot>(Math.min(limit, 2)).fill(shoot), tag });
}

export const POST = withLogin(async (request: Request) => {
  const parsed = NewShoot.safeParse(await request.json().catch(() => null));
  if (!parsed.success) return Response.json({ error: 'bad shoot' }, { status: 400 });
  return Response.json({ ...shoot, id: 2, title: parsed.data.title, kind: parsed.data.kind, hours: parsed.data.hours ?? 1.5 }, { status: 201 });
});
