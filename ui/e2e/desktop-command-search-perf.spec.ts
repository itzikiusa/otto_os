import { expect, test } from '@playwright/test';
import { writeFile } from 'node:fs/promises';
import { apiCtx, seedWorkspace } from './seed';
import { dist, watchFatalUiErrors } from './perf';
import { taskTheme } from './task-evidence';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { catalogRepos, commonTerm, rareTerm, missedTerm } from './command-search-fixture';

function holdResponse() {
  let resolve!: () => void;
  const promise = new Promise<void>(resume => { resolve = resume; });
  return { promise, resolve };
}

test.use({ serviceWorkers: 'block' });

test('command search keeps the latest results when a delayed source finishes after a miss', async ({ page }, info) => {
  test.setTimeout(90_000);
  const size = Number(process.env.OTTO_SEARCH_ROWS ?? 10_000);
  const fatal = watchFatalUiErrors(page);
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
  }, workspace);
  const repos = catalogRepos(size).map(r => ({ ...r, workspace_id: workspace }));
  await page.route('**/workspaces/*/repos', route => route.fulfill({ json: repos }));
  const old = 'delayed-source';
  const requests: string[] = [];
  const slow = holdResponse();
  const current = holdResponse();
  let holding = false;
  let oldFinished = false;
  let attempts = 0;
  await page.route('**/workspaces/*/search?*', async route => {
    const q = new URL(route.request().url()).searchParams.get('q')!;
    if (!holding) return route.fulfill({ json: [] });
    requests.push(q);
    if (q === 'retry-catalog') {
      if (++attempts === 1) return route.fulfill({ status: 503, json: { message: 'Unavailable' } });
      return route.fulfill({ json: [{ id: 'retry', kind: 'repo', title: 'Recovered result', actions: ['open'] }] });
    }
    if (q === old) {
      await slow.promise;
      await route.fulfill({ json: [{ id: 'prior', kind: 'repo', title: 'Prior result', actions: ['open'] }] });
      oldFinished = true;
    } else if (q === rareTerm) {
      await current.promise;
      await route.fulfill({ json: Array.from({ length: 12 }, (_, i) =>
        ({ id: 'new-' + i, kind: 'repo', title: 'Current result ' + (i + 1), actions: ['open'] })) });
    } else await route.fulfill({ json: [] });
  });
  await page.goto('/#/home');
  await expect(page.getByTestId('floating-bar')).toBeAttached({ timeout: 30_000 });
  await page.keyboard.press('Meta+k');
  const input = page.getByRole('combobox', { name: 'Ask Otto or search commands', exact: true });
  await expect(input).toBeFocused();
  const panel = page.getByTestId('floating-bar').locator('.surface');
  const capture = async (name: string) => {
    await expectFullyInViewport(page, panel);
    await expectNoHorizontalOverflow(page);
    if (!process.env.OTTO_TASK_SCREENSHOTS) return;
    const theme = process.env.OTTO_TASK_THEME;
    if (theme) await expect(page.locator('html')).toHaveAttribute('data-scheme', theme);
    await page.screenshot({ animations: 'disabled', scale: 'css', path: info.outputPath(name + '.png') });
  };
  const list = page.locator('#fb-listbox');
  const last = list.locator('[data-cmd="repo.sample-' + (size - 1) + '"]');
  await input.fill(rareTerm);
  await expect(last).toBeVisible({ timeout: 20_000 });

  // Measure in the browser so the Playwright round trip is outside the
  // sample. Check each frame's rows and give it a paint opportunity.
  const samples = await input.evaluate(async (node, terms) => {
    const box = node as HTMLInputElement;
    const frame = () => new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
    const samples = [];
    for (let i = 0; i < 12; i++) {
      for (const [key, query, count] of terms) {
        const start = performance.now();
        box.value = query;
        box.dispatchEvent(new Event('input', { bubbles: true }));
        await frame();
        const list = document.getElementById('fb-listbox')!;
        const options = list.querySelectorAll('[data-cmd^="repo.sample-"]');
        if (options.length !== count || !list.querySelector('.q-inline')?.textContent?.includes(query)
          || (count && !options[0].getClientRects().length)) throw new Error('Stale command results for ' + key);
        const firstFrame = performance.now() - start;
        await frame();
        samples.push({ key, firstFrame, paint: performance.now() - start });
      }
    }
    return samples;
  }, [['common', commonTerm, 8], ['rare', rareTerm, 1], ['miss', missedTerm, 0]] as [string, string, number][]);
  const summary = ['common', 'rare', 'miss'].map(key => {
    const rows = samples.filter(s => s.key === key);
    return { key, frameMs: dist(rows.map(r => r.firstFrame)), paintMs: dist(rows.map(r => r.paint)) };
  });
  await expect(list.getByRole('option')).toHaveCount(1);
  await expect(list).toContainText('Ask Otto');
  await expect(page.locator('.search-status')).toBeEmpty();
  await capture('miss');

  holding = true;
  try {
    await input.fill(old);
    await expect.poll(() => requests).toEqual([old]);
    const start = await page.evaluate(() => performance.now());
    await input.fill(rareTerm);
    await expect(last).toBeVisible();
    const localMs = await page.evaluate(t => performance.now() - t, start);
    await expect.poll(() => requests).toEqual([old, rareTerm]);
    await expect(page.locator('.search-status')).toContainText('Searching');
    await capture('delayed');
    const selected = list.getByRole('option', { selected: true });
    await input.press('ArrowDown');
    const selection = await selected.innerText();
    current.resolve();
    const more = page.getByRole('button', { name: 'Show all 12 workspace results' });
    await expect(more).toBeVisible();
    const workspaceMs = await page.evaluate(t => performance.now() - t, start);
    slow.resolve();
    await expect.poll(() => oldFinished).toBe(true);
    await expect(selected).toHaveText(selection, { useInnerText: true });
    await expect(list).not.toContainText('Prior result');
    await expect(list.getByText(/^Current result /)).toHaveCount(5);
    await capture('partial');
    await expectFullyInViewport(page, more);
    await more.click();
    await expect(input).toBeFocused();
    await expect(list.getByText(/^Current result /)).toHaveCount(12);
    // Force scrolling in a short desktop window. Below 1025 px the shell
    // switches to a separate command sheet and unmounts the floating bar.
    await page.setViewportSize({ width: 1025, height: 480 });
    await expect(input).toBeFocused();
    for (let i = 1; i <= 12; i++) {
      await input.press('ArrowDown');
      await expect(selected).toContainText('Current result ' + i);
    }
    await expect(selected).toBeInViewport({ ratio: 0.99 });
    await capture('continued');
    await expect(list).not.toContainText('Prior result');
    await input.fill('retry-catalog');
    const retry = page.locator('.search-status').getByRole('button', { name: 'Retry', exact: true });
    await expect(retry).toBeInViewport({ ratio: 0.99 });
    await expect(selected).toHaveAttribute('id', 'fb-opt-0');
    await expect(selected).toBeInViewport({ ratio: 0.99 });
    await capture('retry');
    await retry.click();
    await expect(input).toBeFocused();
    await expect(input).toHaveValue('retry-catalog');
    await expect(list).toContainText('Recovered result');
    expect(attempts).toBe(2);
    expect(fatal).toEqual([]);
    const report = { size, engine: info.project.name, summary, localMs, workspaceMs, requests, samples };
    await writeFile(info.outputPath('search-perf.json'), JSON.stringify(report, null, 2));
  } finally {
    slow.resolve();
    current.resolve();
  }
});

for (const sheet of [false, true]) {
  test('repository suggestions stay in the selected workspace while its list is pending ' + (sheet ? 'in sheet' : 'in bar'), async ({ page }, info) => {
    await taskTheme(page);
    const { ctx, base } = await apiCtx();
    const first = await seedWorkspace(ctx, base, 'North catalog');
    const destination = sheet ? 'South catalog sheet' : 'South catalog bar';
    const second = await seedWorkspace(ctx, base, destination);
    await ctx.dispose();
    await page.addInitScript(({ first, sheet }) => {
      localStorage.setItem('otto_workspace', first);
      localStorage.setItem('otto_bar_pref', sheet ? 'hidden' : 'auto');
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto_orch_fallback', '0');
    }, { first, sheet });
    const hold = holdResponse();
    let pending = false;
    await page.route('**/workspaces/*/repos', async route => {
      const id = route.request().url().includes('/' + first + '/') ? first : second;
      if (id === second) {
        pending = true;
        await hold.promise;
      }
      const name = id === first ? 'north' : 'south';
      const rows = catalogRepos(30).map(row => ({ ...row, id: name + row.id, workspace_id: id, name: name + '-' + row.name }));
      return route.fulfill({ json: rows });
    });
    await page.route('**/workspaces/*/search?*', route => route.fulfill({ json: [] }));
    await page.goto('/#/home');
    const sw = page.getByTestId('nav-ws-switcher');
    await expect(sw).toHaveAccessibleName(/^North catalog/);
    if (!sheet) await expect(page.getByTestId('floating-bar')).toBeAttached();
    const input = page.getByRole('combobox', { name: sheet ? 'Search commands' : 'Ask Otto or search commands', exact: true });
    const list = page.locator(sheet ? '#pal-listbox' : '#fb-listbox');
    const open = async () => {
      await page.keyboard.press('Meta+k');
      await expect(input).toBeFocused();
      await input.fill('in:repo ' + rareTerm);
    };
    await open();
    const previous = list.getByText(/Open repository north-/);
    await expect(previous).toBeVisible();
    await input.press('Escape');
    if (!sheet) await input.press('Escape');
    await sw.click();
    await expect(page.locator('.ctx-menu')).toBeVisible();
    const filter = page.getByPlaceholder('Switch workspace…');
    if (await filter.isVisible()) await filter.fill(destination);
    await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: new RegExp(destination) }).first().click();
    await expect(sw).toHaveAccessibleName(new RegExp('^' + destination));
    try {
      await open();
      await expect.poll(() => pending).toBe(true);
      await expect(previous).toHaveCount(0);
    } finally {
      hold.resolve();
    }
    await expect(list.getByText(/Open repository south-/)).toBeVisible();
    await expect(previous).toHaveCount(0);
    await expect(input).toBeFocused();
    await expect(page.locator(sheet ? '#pal-status' : '.search-status').filter({ hasText: 'Searching…' })).toHaveCount(0);
    if (process.env.OTTO_TASK_SCREENSHOTS) await page.screenshot({ path: info.outputPath('workspace.png'), scale: 'css', animations: 'disabled' });
    await input.fill('in:repo ' + commonTerm);
    const rows = list.locator('[data-cmd^="repo.south"]');
    const more = page.getByRole('button', { name: /More matches/ });
    await expect(more).toBeVisible();
    const size = await rows.count();
    expect(size).toBeGreaterThan(0);
    for (let visible = size; visible < 30; visible += size) {
      await expect(more).toHaveText('More matches (' + (30 - visible) + ' left)');
      const prior = await rows.allTextContents();
      await more.click();
      await expect(rows).toHaveCount(Math.min(visible + size, 30));
      expect((await rows.allTextContents()).slice(0, visible)).toEqual(prior);
      await expect(input).toBeFocused();
    }
    await expect(more).toBeHidden();
    expect(new Set(await rows.evaluateAll(nodes => nodes.map(n => n.getAttribute('data-cmd')))).size).toBe(30);
    await expectNoHorizontalOverflow(page);
    if (process.env.OTTO_TASK_SCREENSHOTS) await page.screenshot({ path: info.outputPath('expanded.png'), scale: 'css', animations: 'disabled' });
  });
}
