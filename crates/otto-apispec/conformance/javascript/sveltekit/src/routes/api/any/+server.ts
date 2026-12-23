import type { RequestHandler } from './$types';

export const fallback: RequestHandler = ({ request }) => new Response(`I caught your ${request.method} request!`);
