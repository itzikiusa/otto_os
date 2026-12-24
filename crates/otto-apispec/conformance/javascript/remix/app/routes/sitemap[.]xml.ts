export const loader = () => new Response('<urlset></urlset>', { headers: { 'Content-Type': 'application/xml' } });
