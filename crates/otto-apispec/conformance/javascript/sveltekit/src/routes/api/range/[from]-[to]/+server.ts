import { json } from '@sveltejs/kit';

export const GET = ({ params }) => json({ from: params.from, to: params.to });
