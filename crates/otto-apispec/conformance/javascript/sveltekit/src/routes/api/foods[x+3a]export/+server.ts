export function GET() {
  return new Response('id\n1\n', { headers: { 'content-type': 'text/csv' } });
}
