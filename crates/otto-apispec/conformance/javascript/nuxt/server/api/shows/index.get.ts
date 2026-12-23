export default defineEventHandler((event) => {
  const { limit = 10, tag } = getQuery<{ limit?: number; tag?: string }>(event);
  return { shows: Array(Math.min(Number(limit), 2)).fill(show), tag };
});
