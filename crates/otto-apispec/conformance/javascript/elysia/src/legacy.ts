/** Any function from a request to an answer can be mounted. */
export const legacy = {
  fetch: (request: Request) => new Response(new URL(request.url).pathname),
};
