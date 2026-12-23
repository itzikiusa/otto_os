export default defineEventHandler((event) => {
  const id = Number(getRouterParam(event, 'id'));
  if (id === 0) throw createError({ statusCode: 404, statusMessage: 'no such show' });
  return { ...show, id };
});
