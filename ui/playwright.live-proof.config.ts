import base from './playwright.config';
import { defineConfig, devices } from '@playwright/test';

/** Two real windows on the isolated daemon (e2e/live-proof.ts): one worker,
 *  because a case watches a page for 20 s or more and times what it sees. */
export default defineConfig({
  ...base,
  testMatch: /live-proof-.*\.spec\.ts/,
  workers: 1,
  fullyParallel: false,
  timeout: 240_000,
  projects: [{ name: 'live-proof', use: { ...devices['Desktop Chrome'], storageState: base.use?.storageState } }],
});
