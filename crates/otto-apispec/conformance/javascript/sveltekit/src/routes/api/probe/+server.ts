export const HEAD = () => new Response(null);
export const OPTIONS = () => new Response(null, { status: 204 });
export const QUERY = async ({ request }) => Response.json({ asked: await request.text() });
