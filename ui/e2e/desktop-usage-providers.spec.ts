import { test, expect, type Page } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import { routeUsage, usageSummary } from './usage-page-fixture';
import { holdResponse } from './controlled-transport';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

const families = ['agy', 'grok', 'muse', 'opencode', 'pi', 'gemini', 'claude', 'codex', 'claude-work'];
const custom = 'research-assistant-with-a-long-cli-name';

async function providerData(page: Page, onlyUnmetered = false) {
  await routeUsage(page);
  const base = usageSummary();
  const day = base.daily.at(-1)!.day;
  const models = (onlyUnmetered ? [] : families).map((provider, i) => ({
    ...base.providers[0], provider, model: 'model-' + provider, total_tokens: 100 * (i + 1), cost_usd: (i + 1) / 10,
  }));
  const sessions = models.map((m) => ({
    ...base.sessions[1], ...m, session_id: m.provider, title: 'Project ' + m.provider, account_label: m.provider === 'codex' ? 'Work' : null,
    provider_slug: m.provider === 'claude' ? 'claudework' : null,
  }));
  if (!onlyUnmetered) sessions.push({
    ...sessions.find((s) => s.provider === 'codex')!, session_id: 'home', title: 'Recipe', account_label: 'Personal',
  });
  const missing = [custom, 'opencode', 'pi', 'gemini'].map((provider, i) => ({
    ...base.sessions[1], provider, model: '', session_id: 'unknown-' + provider, historical: !i,
    title: i ? 'Terminal ' + provider : null, account_label: null, total_tokens: 0, cost_usd: 0, first_active: day + ' 14:31:53.100', last_active: day + ' 16:07:17.000',
  }));
  const summary = {
    ...base, total_tokens: onlyUnmetered ? 0 : 4500, total_events: models.length, total_cost_usd: onlyUnmetered ? 0 : 4.5,
    models, providers: models, daily_models: models.map(m => ({ ...m, day })), daily: onlyUnmetered ? [] : base.daily,
    sessions, session_count: sessions.length, unmetered_session_count: missing.length, by_kind: onlyUnmetered ? [] : base.by_kind,
  };
  const requests: URL[] = [];
  await page.route('**/usage/summary?**', r => r.fulfill({ json: summary }));
  await page.route('**/usage/report?**', r => {
    requests.push(new URL(r.request().url()));
    return r.fulfill({ json: { sessions, unmetered_sessions: missing, unmetered_session_count: missing.length } });
  });
  await page.goto('/#/usage');
  return requests;
}

for (const width of [390, 1280]) {
  test.describe('Usage at ' + width, () => {
    test.use({ viewport: { width, height: 810 }, hasTouch: width < 600, colorScheme: width < 600 ? 'dark' : 'light' });
    test('per-provider model scales, aliases, distinct accounts and sessions with no readings', async ({ page }, info) => {
      const requests = await providerData(page);
      await page.getByTestId('usage-where-model').click();
      await page.getByText('Models per day', { exact: true }).click();
      const select = page.getByRole('combobox', { name: 'Model provider' });
      const details = page.getByTestId('usage-model-details').getByRole('status');
      for (const [i, id] of families.entries()) {
        await select.selectOption(id);
        await expect(page.locator('.cost-row')).toContainText('model-' + id);
        await expect(details).toContainText('model-' + id);
        await expect(details).toContainText(100 * (i + 1) + ' tokens');
      }
      await page.getByRole('button', { name: 'Est. cost' }).click();
      await expect(page.locator('.model-svg')).toHaveAccessibleName(/estimated cost.*peak \$0.90/);
      await expect(details).toContainText('model-claude-work $0.90');
      await expectNoHorizontalOverflow(page);
      expect(requests).toHaveLength(0);

      await page.getByTestId('usage-where-provider').click();
      await page.getByRole('button', { name: 'View Codex history' }).click();
      const provider = page.getByLabel('Session provider');
      const account = page.getByLabel('Session account');
      await expect(provider).toHaveValue('codex');
      const row = page.locator('.sess-row');
      await expect(row).toHaveCount(2);
      await account.selectOption('Codex · Work');
      await expect(row).toContainText('Project codex');
      await account.selectOption('Codex · Personal');
      await expect(row).toContainText('Recipe');
      for (const alias of ['claudework', 'claude-work']) {
        await provider.selectOption(alias);
        await expect(row).toHaveCount(1);
        await expect(row).toContainText(alias);
      }
      await page.getByRole('button', { name: '4 sessions without token data' }).click();
      await expect(provider).toHaveValue('');
      await expect(page.getByLabel('Token reporting')).toHaveValue('unmetered');
      await expect(row).toHaveCount(4);
      await expect(page.locator('.sess-vlist')).not.toContainText(/0 tokens|\$/);
      await provider.selectOption(custom);
      await expect(row).toContainText('No token data');
      await expect(row).toContainText('History');
      await expect(row).toContainText(/, 2:31\sPM – .*, 4:07\sPM/);
      await expect(row.getByRole('button')).toHaveCount(0);
      await expectNoHorizontalOverflow(page);
      await page.screenshot({ path: info.outputPath('usage-provider.png'), scale: 'css' });
      const download = page.waitForEvent('download');
      await page.getByTestId('usage-export').click();
      const [cols, entry, ...more] = (await readFile(await (await download).path(), 'utf8')).split('\n');
      expect(more).toHaveLength(0);
      const cells = Object.fromEntries(cols.split(',').map((key, i) => [key, entry.split(',')[i]]));
      expect(cells).toMatchObject({ measurement: 'unmetered', provider: custom, total_tokens: '', cost_usd: '', historical: 'yes' });
      expect(cells.first_active).toMatch(/ 14:31:53\.100$/);
      expect(cells.last_active).toMatch(/ 16:07:17\.000$/);
      expect(requests).toHaveLength(1);
      expect(requests[0].searchParams.get('include')).toBe('unmetered_sessions');
      expect(requests[0].searchParams.get('otto_only')).toBe('true');
    });
  });
}

test('a window containing only unmetered activity opens history directly', async ({ page }) => {
  await providerData(page, true);
  await expect(page.getByRole('heading', { name: 'Session activity' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'Session history' })).toBeVisible();
  await expect(page.locator('.sess-row')).toHaveCount(4);
  await expect(page.getByTestId('usage-spend')).not.toContainText(/0 tokens|\$/);
  await expect(page.getByRole('heading', { name: /tokens in/ })).toHaveCount(0);
  await expect(page.locator('.daily-svg')).toHaveCount(0);
  await page.getByLabel('Session provider').selectOption('pi');
  await expect(page.locator('.sess-row')).toContainText('Terminal pi');
});

test('refresh preserves current provider history, blocks stale exports and recovers inline', async ({ page }) => {
  await providerData(page);
  await page.getByRole('button', { name: 'View Codex history' }).click();
  await page.getByLabel('Session account').selectOption('Codex · Work');
  const row = page.locator('.sess-row');
  await expect(row).toContainText('Project codex');
  const held = await holdResponse(page, { path: /usage\/report\?.*include=unmetered_sessions/, scope: 'Session history' });
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await held.pending;
  await expect(row).toContainText('Project codex');
  const csv = page.getByTestId('usage-export');
  await expect(csv).toBeDisabled();
  await held.failUntil(503, 'History unavailable', () =>
    expect(page.getByTestId('usage-where')).toContainText('Couldn’t refresh session history'));
  await expect(row).toContainText('Project codex');
  await expect(csv).toBeDisabled();
  await page.getByTestId('usage-where').getByRole('button', { name: 'Retry' }).click();
  await expect(csv).toBeEnabled();
  await page.getByRole('button', { name: 'Clear filters' }).click();
  await expect(page.getByLabel('Session provider')).toHaveValue('');
  await expect(page.getByLabel('Session account')).toHaveValue('');
});

test('history paginates both sets, retries a failed page and exports each session once', async ({ page }) => {
  await routeUsage(page);
  const base = usageSummary();
  const make = (prefix: string, i: number) => ({
    ...base.sessions[1], session_id: prefix + i, title: prefix + ' ' + i,
  });
  const measured = Array.from({ length: 1001 }, (_, i) => make('recorded', i));
  const missing = Array.from({ length: 1001 }, (_, i) => make('terminal', i));
  await page.route('**/usage/summary?**', r => r.fulfill({ json: {
    ...base, sessions: measured.slice(0, 50), session_count: measured.length, unmetered_session_count: missing.length,
  } }));
  const offsets: number[] = [];
  await page.route('**/usage/report?**', r => {
    const offset = Number(new URL(r.request().url()).searchParams.get('sessions_offset'));
    offsets.push(offset);
    // The tail repeats one ID from each set, as can happen across a live offset.
    return r.fulfill({ json: {
      sessions: measured.slice(offset ? offset - 1 : 0, offset + 1000),
      unmetered_sessions: missing.slice(offset ? offset - 1 : 0, offset + 1000),
      unmetered_session_count: missing.length,
    } });
  });
  await page.goto('/#/usage');
  await page.getByTestId('usage-where-session').click();
  const where = page.getByTestId('usage-where');
  await expect(where).toContainText('2000 of 2002 sessions');
  await expect(where).toContainText('Filters and CSV cover the 2000 loaded sessions');
  await expect(page.getByTestId('usage-export')).toHaveAttribute('title', /loaded only/);
  const held = await holdResponse(page, { path: /usage\/report\?.*sessions_offset=1000/, scope: 'Next page' });
  const load = page.getByRole('button', { name: 'Load more history' });
  await load.click();
  await held.pending;
  await expect(load).toBeDisabled();
  await held.failUntil(503, 'Second page unavailable', () =>
    expect(where.getByRole('button', { name: 'Retry' })).toBeVisible());
  await expect(where).toContainText('2000 of 2002 sessions');
  await expect(page.locator('.sess-row').first()).toBeVisible();
  await where.getByRole('button', { name: 'Retry' }).click();
  await expect(where).toContainText('2002 of 2002 sessions');
  await expect(load).toHaveCount(0);
  await expect(page.getByTestId('usage-export')).not.toHaveAttribute('title', /loaded only/);
  await page.getByLabel('Search sessions or dates').fill(' 1000');
  await expect(page.locator('.sess-row')).toHaveCount(2);
  await expect(where).toContainText('recorded 1000');
  await expect(where).toContainText('terminal 1000');
  await page.getByRole('button', { name: 'Clear filters' }).click();
  const download = page.waitForEvent('download');
  await page.getByTestId('usage-export').click();
  const body = await readFile(await (await download).path(), 'utf8');
  expect(body.split('\n')).toHaveLength(2003);
  expect(offsets).toEqual([0, 1000]);
  await page.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect.poll(() => offsets).toEqual([0, 1000, 0, 1000]);
  await expect(where).toContainText('2002 of 2002 sessions');
});

test('old daemon ignoring offset keeps partial history usable and prevents a pagination loop', async ({ page }) => {
  await routeUsage(page);
  const base = usageSummary();
  const sessions = Array.from({ length: 1000 }, (_, i) => ({ ...base.sessions[1], session_id: String(i) }));
  await page.route('**/usage/summary?**', r => r.fulfill({ json: { ...base, session_count: 1080 } }));
  let calls = 0;
  await page.route('**/usage/report?**', r => {
    calls++;
    return r.fulfill({ json: { sessions } });
  });
  await page.goto('/#/usage');
  await page.getByTestId('usage-where-session').click();
  await page.getByRole('button', { name: 'Show more history' }).click();
  const load = page.getByRole('button', { name: 'Load more history' });
  await load.click();
  await expect(page.getByTestId('usage-where')).toContainText('No additional sessions returned');
  await expect(load).toHaveCount(0);
  await expect(page.getByTestId('usage-where')).toContainText('1000 of 1080 sessions');
  await expect(page.getByTestId('usage-export')).toBeEnabled();
  expect(calls).toBe(2);
});

test('a late history page cannot reappear in a shorter range or its CSV', async ({ page }) => {
  await routeUsage(page);
  const base = usageSummary();
  const old = Array.from({ length: 1000 }, (_, i) => ({
    ...base.sessions[1], session_id: 'previous-' + i, title: 'Previous range',
  }));
  const recent = { ...base.sessions[1], title: 'This week' };
  await page.route('**/usage/summary?**', r => {
    const days = Number(new URL(r.request().url()).searchParams.get('days'));
    return r.fulfill({ json: {
      ...base, days, session_count: days === 7 ? 1 : 1100, sessions: days === 7 ? [recent] : old.slice(0, 50),
    } });
  });
  await page.route('**/usage/report?**', r => r.fulfill({ json: { sessions: old } }));
  await page.goto('/#/usage');
  await page.getByTestId('usage-where-session').click();
  await page.getByRole('button', { name: 'Show more history' }).click();
  const held = await holdResponse(page, { path: /usage\/report\?.*sessions_offset=1000/, scope: 'Old window' });
  await page.getByRole('button', { name: 'Load more history' }).click();
  await held.pending;
  await page.getByRole('button', { name: '7d', exact: true }).click();
  await expect(page.locator('.sess-row')).toHaveCount(1);
  await expect(page.locator('.sess-row')).toContainText('This week');
  await held.release({ sessions: [{ ...old[0], session_id: 'late' }] });
  const download = page.waitForEvent('download');
  await page.getByTestId('usage-export').click();
  const csv = await readFile(await (await download).path(), 'utf8');
  expect(csv).toContain('This week');
  expect(csv).not.toContain('Previous range');
  await expect(page.locator('.sess-row')).toHaveCount(1);
});
