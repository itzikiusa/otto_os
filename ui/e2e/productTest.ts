// These tests exercise the optional story UI. Opt in explicitly for their
// contexts, including additional windows, without changing the clean-device
// default used by the rest of the suite.
import { test as base } from '@playwright/test';
export * from '@playwright/test';

export const test = base.extend({
  context: async ({ context }, use) => {
    await context.addInitScript(() => localStorage.setItem('otto.builtin.product', '1'));
    await use(context);
  },
});
