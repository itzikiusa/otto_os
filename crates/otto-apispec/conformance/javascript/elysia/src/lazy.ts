import { Elysia } from 'elysia';

const lazy = new Elysia().get('/lazy', () => ({ lazy: true }));

export default lazy;
