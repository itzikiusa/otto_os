import { z } from 'zod';

const NewShow = z.object({
  title: z.string().min(1),
  minutes: z.number().optional(),
  kind: z.enum(['talk', 'music']).default('talk'),
});

export default defineEventHandler(async (event) => {
  requireLogin(event);
  const body = await readValidatedBody(event, NewShow.parse);
  setResponseStatus(event, 201);
  return { ...show, id: 2, title: body.title, minutes: body.minutes ?? 30.5, kind: body.kind };
});
