import { Hono } from 'hono';

/** Handed over as a plain fetch function. */
const legacy = new Hono();
legacy.get('/programme', (c) => c.json({ pages: 4 }));

export default legacy;
