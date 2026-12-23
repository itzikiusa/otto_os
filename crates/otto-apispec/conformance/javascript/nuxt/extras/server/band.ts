export default defineEventHandler((event) => ({ band: getRouterParam(event, 'band') }));
