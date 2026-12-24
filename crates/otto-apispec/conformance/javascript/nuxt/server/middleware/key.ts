export default defineEventHandler((event) => {
  const { pathname } = getRequestURL(event);
  if (pathname.startsWith('/api/admin/') && getHeader(event, 'x-api-key') !== 'letmein') {
    throw createError({ statusCode: 401, statusMessage: 'key needed' });
  }
});
