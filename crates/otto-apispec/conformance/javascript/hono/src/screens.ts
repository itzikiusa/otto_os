import { createRoute, OpenAPIHono, z } from '@hono/zod-openapi';

const Screen = z
  .object({ id: z.number().int().openapi({ example: 1 }), name: z.string(), seats: z.number().int(), size: z.number().nullable() })
  .openapi('Screen');

const getScreen = createRoute({
  method: 'get',
  path: '/{id}',
  tags: ['screens'],
  summary: 'One screen',
  request: { params: z.object({ id: z.coerce.number().int().openapi({ param: { name: 'id', in: 'path' } }) }) },
  responses: {
    200: { content: { 'application/json': { schema: Screen } }, description: 'The screen' },
    404: { content: { 'application/json': { schema: z.object({ error: z.string() }) }, }, description: 'No such screen' },
  },
});

const addScreen = createRoute({
  method: 'post',
  path: '/',
  request: {
    query: z.object({ dryRun: z.enum(['yes', 'no']).optional() }),
    headers: z.object({ 'x-trace-id': z.string().optional() }),
    body: { required: true, content: { 'application/json': { schema: Screen.omit({ id: true }) } } },
  },
  responses: { 201: { content: { 'application/json': { schema: Screen } }, description: 'Added' } },
});

export const screens = new OpenAPIHono();

screens.openapi(getScreen, (c) => {
  const { id } = c.req.valid('param');
  if (id === 0) return c.json({ error: 'no such screen' }, 404);
  return c.json({ id, name: 'Blue', seats: 80, size: null }, 200);
});
screens.openapi(addScreen, (c) => c.json({ id: 2, ...c.req.valid('json') }, 201));
