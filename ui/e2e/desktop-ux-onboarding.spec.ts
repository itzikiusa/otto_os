import { test, expect } from '@playwright/test';
import { expectFullyInViewport } from './helpers';

// The empty-workspace fixture must not be bypassed by the app worker.
test.use({ serviceWorkers: 'block' });

for (const direction of ['ltr', 'rtl']) {
  test(`first-run setup keeps controls reachable on a phone (${direction})`, async ({ page }, info) => {
    await page.setViewportSize({ width: 375, height: 812 });
    await page.addInitScript((dir) => localStorage.setItem('otto_direction', dir), direction);
    await page.route('**/api/v1/workspaces', (route) => route.fulfill({ json: [] }));
    await page.route('**/api/v1/runtime-sessions', (route) => route.fulfill({ json: [] })); // no threads either: a first-timer
    await page.route('**/api/v1/library/bundled', (route) => route.fulfill({ json:
      ['grill', 'correctness-review', 'security-review', 'insights'].map((name) => ({
        name, category: 'Review', version: 1, description: 'Synthetic setup skill',
        installed_version: null, state: 'not_installed', update_available: false,
      })),
    }));
    await page.goto('/#/agents');
    const coach = page.locator('.coach');
    await expect(coach).toBeVisible();
    // Session bootstrap may briefly replace the coach with its loading state.
    await expect.poll(async () => (await coach.boundingBox())?.width ?? Infinity).toBeLessThanOrEqual(375);
    await expect.poll(async () => coach.evaluate((el) => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(2);
    await expect(coach.locator('.tool-chips .chip').first()).toBeVisible();
    await expect.poll(() => coach.locator('.tool-chips .chip').evaluateAll((chips) =>
      Math.max(0, ...chips.map((chip) => chip.scrollHeight - chip.clientHeight)),
    )).toBeLessThanOrEqual(2);
    const browse = coach.getByRole('button', { name: 'Browse…', exact: true });
    await browse.scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, browse);
    // Example paths can change to fit narrow screens. Check what a user can
    // locate by its accessible name and make sure neither field is prefilled.
    for (const name of ['Workspace name', 'Workspace folder']) {
      const field = coach.getByRole('textbox', { name, exact: true });
      await expect(field).toBeVisible();
      await expect(field).toHaveValue('');
    }
    await expect(coach.getByRole('button', { name: 'Create workspace' })).toBeDisabled();
    await page.locator('.coach-wrap').evaluate((el) => { el.scrollTop = 0; });
    await page.screenshot({ path: info.outputPath('onboarding.png') });
  });
}
