import { createCookie, json, type LoaderFunctionArgs } from '@remix-run/node';

import { requireKey } from '~/utils/login.server';

export async function loader({ request }: LoaderFunctionArgs) {
  requireKey(request);
  const cookies = request.headers.get('Cookie') ?? '';
  return json({ theme: /theme=(\w+)/.exec(cookies)?.[1], trace: request.headers.get('X-Trace-Id') ?? 'none' });
}
