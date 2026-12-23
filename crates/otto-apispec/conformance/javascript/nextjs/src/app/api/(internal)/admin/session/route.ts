import { cookies, headers } from 'next/headers';

export async function GET() {
  const theme = (await cookies()).get('theme')?.value;
  const trace = (await headers()).get('x-trace-id') ?? 'none';
  return Response.json({ theme, trace });
}
