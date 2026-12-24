import type { Actions } from './$types';

export const actions: Actions = {
  send: async ({ request }) => {
    const data = await request.formData();
    return { text: data.get('text') };
  },
};
