export default defineEventHandler(async (event) => {
  const { guest } = await readBody(event);
  return { guest };
});
