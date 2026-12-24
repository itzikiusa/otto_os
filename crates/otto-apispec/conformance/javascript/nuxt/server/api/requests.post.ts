// What it takes and gives is told by the route's meta.
defineRouteMeta({
  openAPI: {
    summary: 'Ask for a song',
    tags: ['requests'],
    parameters: [
      { in: 'query', name: 'show', required: true, schema: { type: 'integer' } },
      { in: 'header', name: 'x-listener', schema: { type: 'string' } },
    ],
    requestBody: {
      required: true,
      content: {
        'application/json': {
          schema: { type: 'object', required: ['song'], properties: { song: { type: 'string' }, greeting: { type: 'string', maxLength: 80 } } },
        },
      },
    },
    responses: {
      201: { description: 'Taken', content: { 'application/json': { schema: { type: 'object', properties: { place: { type: 'integer' } } } } } },
      409: { description: 'Asked for already' },
    },
  },
});

export default defineEventHandler(async (event) => {
  if (!getQuery(event).show) throw createError({ statusCode: 400, statusMessage: 'Which show?' });
  const { song } = await readBody(event);
  setResponseStatus(event, 201);
  return { place: song.length };
});
