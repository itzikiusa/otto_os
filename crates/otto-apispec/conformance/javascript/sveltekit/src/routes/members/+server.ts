import { json } from '@sveltejs/kit';

// The same address is a page for browsers.
export const GET = () => json([{ name: 'Kim' }]);
