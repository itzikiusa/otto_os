import type { ActionFunctionArgs } from '@remix-run/node';

export const action = async ({ request }: ActionFunctionArgs) => new Response(null, { status: request.method === 'POST' ? 204 : 405 });
