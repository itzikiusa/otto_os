export default defineEventHandler((event) => {
  if (event.method !== 'GET') throw createError({ statusCode: 405 });
  setHeader(event, 'content-type', 'text/xml');
  return '<urlset></urlset>';
});
