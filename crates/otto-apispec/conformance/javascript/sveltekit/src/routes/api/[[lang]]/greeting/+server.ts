import { json } from '@sveltejs/kit';

export const GET = ({ params }) => json({ lang: params.lang ?? 'en' });
