import { NextResponse } from 'next/server';

import { withLogin } from '@/lib/auth';
import { shoot } from '@/lib/shoots';

type Context = { params: Promise<{ id: string }> };

export async function GET(_request: Request, { params }: Context) {
  const { id } = await params;
  if (id === '0') return NextResponse.json({ error: 'no such shoot' }, { status: 404 });
  return NextResponse.json({ ...shoot, id: Number(id) });
}

export async function PATCH(request: Request, ctx: Context) {
  const { id } = await ctx.params;
  const { title }: { title: string } = await request.json();
  return NextResponse.json({ ...shoot, id: Number(id), title });
}

async function remove() {
  return new NextResponse(null, { status: 204 });
}

export const DELETE = withLogin<Context>(remove);
