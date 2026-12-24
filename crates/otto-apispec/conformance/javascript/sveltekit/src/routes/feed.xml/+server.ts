export const prerender = false;

export function GET() {
  return new Response('<rss version="2.0"></rss>', { headers: { 'content-type': 'text/xml' } });
}
