export default defineEventHandler({
  onRequest: [requireLogin],
  handler: (event) => {
    setResponseStatus(event, 204);
    return null;
  },
});
