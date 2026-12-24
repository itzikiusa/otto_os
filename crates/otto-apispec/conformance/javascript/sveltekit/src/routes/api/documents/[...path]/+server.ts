import { json } from '@sveltejs/kit';

export const GET = ({ params }) => json({ path: params.path });
