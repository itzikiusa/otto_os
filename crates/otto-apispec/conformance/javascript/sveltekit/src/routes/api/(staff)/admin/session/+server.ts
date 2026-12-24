import { json } from '@sveltejs/kit';

export const GET = ({ cookies, request }) => json({ theme: cookies.get('theme'), trace: request.headers.get('x-trace-id') ?? 'none' });
