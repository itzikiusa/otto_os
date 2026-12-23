export default defineEventHandler((event) => {
  setHeader(event, 'content-type', 'text/csv');
  return sendStream(event, new Blob(['id\n1\n']).stream());
});
