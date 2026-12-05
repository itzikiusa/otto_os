import { test, expect } from '@playwright/test';

test.use({ serviceWorkers: 'block' });

test('Usage counts all sessions through the header menu and ignores an older summary failure', async ({ page }) => {
  let releaseInitial: (() => void) | undefined;
  let initial = true;
  const tokens = { events: 2, input_tokens: 100, output_tokens: 100, cache_read_tokens: 0, cache_write_tokens: 0, total_tokens: 200, cost_usd: 7 };
  await page.route('**/api/v1/usage/summary?*', async (route) => {
    const query = new URL(route.request().url()).searchParams;
    if (initial) {
      initial = false;
      await new Promise<void>((resolve) => { releaseInitial = resolve; });
      return route.fulfill({ status: 503, json: { code: 'upstream', message: 'Stale thirty-day failure' } });
    }
    return route.fulfill({ json: {
      days: Number(query.get('days')), total_events: 2, total_input_tokens: 100, total_output_tokens: 100,
      total_cache_read_tokens: 0, total_cache_write_tokens: 0, total_tokens: 200, total_cost_usd: 7, session_count: 1,
      providers: [{ provider: query.get('otto_only') === 'false' ? 'codex' : 'claude', ...tokens }],
      daily: [], sessions: [], by_kind: [],
    } });
  });
  await page.goto('/#/usage');
  await expect.poll(() => !!releaseInitial).toBe(true);
  await page.getByRole('group', { name: 'Time window' }).getByRole('button', { name: '7d', exact: true }).click();
  const more = page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true });
  await more.click();
  const scope = page.getByRole('menuitemcheckbox', { name: 'Otto sessions only', exact: true });
  await expect(scope).toBeChecked();
  await scope.click();
  releaseInitial!();
  await expect(page.getByTestId('usage-where').getByText('Codex', { exact: true })).toBeVisible();
  await expect(page.getByText('Stale thirty-day failure')).toHaveCount(0);
  await more.click();
  await expect(scope).not.toBeChecked();
});
