import { addServerHandler, createResolver, defineNuxtModule } from 'nuxt/kit';

export default defineNuxtModule({
  meta: { name: 'tuner' },
  setup() {
    const { resolve } = createResolver(import.meta.url);
    addServerHandler({ route: '/tuner/:band', method: 'get', handler: resolve('./server/band.ts') });
  },
});
