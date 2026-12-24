export default defineEventHandler((event) => ({
  theme: getCookie(event, 'theme'),
  trace: getRequestHeader(event, 'x-trace-id') ?? 'none',
}));
