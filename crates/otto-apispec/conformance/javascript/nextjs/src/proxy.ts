import { NextResponse, type NextRequest } from 'next/server';

export function proxy(request: NextRequest) {
  if (request.headers.get('x-api-key') !== 'letmein') {
    return NextResponse.json({ error: 'key needed' }, { status: 401 });
  }
  return NextResponse.next();
}

export const config = { matcher: '/api/admin/:path*' };
