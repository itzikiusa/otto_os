export default defineEventHandler((event) => {
  assertMethod(event, ['GET', 'PUT']);
  const { id, guest } = getRouterParams(event);
  return { id, guest };
});
