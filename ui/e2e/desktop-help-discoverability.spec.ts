import { expect, test, type Page } from '@playwright/test';
import { realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { createProject, openProject, report, saveReport } from './securityReviewFixture';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.setTimeout(120_000);

async function stubTourFilm(page: Page): Promise<void> {
  await page.route('**/walkthroughs/resolve**', (r) => r.fulfill({ status: 502, body: '{}' }));
  await page.route(/otto-tour[^/]*\.(mp4|jpg|vtt)(\?(?!import)|$)/, (r) => r.abort('internetdisconnected'));
}

async function prepareFresh(page: Page, workspace: string): Promise<void> {
  await taskTheme(page);
  await stubTourFilm(page);
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_rail_expanded', '1');
    localStorage.removeItem('otto_firstrun_dismissed');
  }, workspace);
}

test('F7: compiled guide links resolve and infrastructure guides match the sidebar', async ({ page }) => {
  await stubTourFilm(page);
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.removeItem('otto_scheme');
  });
  await page.setViewportSize({ width: 1280, height: 840 });
  await page.goto('/#/walkthroughs/getting-started');
  const article = page.getByTestId('guide-article');
  await expect(article).toContainText('Shared terms');
  const guides = await page.getByTestId('guide-row').evaluateAll(rows => rows.map(row => ({
    id: row.getAttribute('data-guide')!, title: row.querySelector('.side-row-title')!.textContent!.trim(),
  })));
  const ids = new Set(guides.map(guide => guide.id));
  // Product is an optional plugin, off on a new device: its guide is not in
  // the list, but a link to it must still open it and say how to turn it on.
  expect(ids.has('product')).toBe(false);
  // Plain angle-bracket placeholders can be parsed as HTML and disappear
  // between the source markdown and the visible, sanitized article.
  const labels: Record<string, string[]> = {
    'getting-started': ['Go to IDE', 'More', 'Menu'],
    ci: ['Jenkins: ‹controller›', 'Edit connection…'],
    agents: ['Start thread', 'Options', 'Working folder'],
    ide: ['On a phone, tap Files'],
    'command-bar': ['Go to ‹module›', 'Focus ‹session›', 'close ‹name›', 'send to ‹name›'],
    'desktop-app': ['Go to ‹module›', 'Focus ‹session›', 'Update to ‹version›', 'Updated to ‹version›'],
    product: ['Test Cases — ‹story title›'],
    settings: ['Open ‹pane›'],
    threads: ['‹Agent› commands', '‹titles›', 'What should we build?'],
  };
  let links = 0, productLinks = 0;
  for (const { id, title } of guides) {
    await page.locator(`[data-guide="${id}"]`).press('Enter');
    await expect(article).toHaveAttribute('data-guide-id', id);
    await expect(article.locator('.guide-head h2')).toHaveText(title);
    const body = article.locator('.guide-body');
    await expect(body).not.toBeEmpty();
    for (const label of labels[id] ?? []) await expect(body).toContainText(label);
    for (const href of await body.locator('a').evaluateAll(rows => rows.map(row => row.getAttribute('href') ?? ''))) {
      if (!href.startsWith('#/walkthroughs/')) continue;
      if (href === '#/walkthroughs/product') { productLinks++; continue; }
      expect(ids.has(href.slice('#/walkthroughs/'.length)), `${id} → ${href}`).toBe(true);
      links++;
    }
  }
  expect(productLinks).toBeGreaterThan(0);
  await page.locator('[data-guide="workflows"]').press('Enter');
  await article.getByRole('link', { name: 'Product', exact: true }).press('Enter');
  await expect(article).toHaveAttribute('data-guide-id', 'product');
  await expect(article.locator('.guide-head h2')).toHaveText('Product');
  await expect(article).toContainText('Settings → Appearance → Built-in plugins');
  for (const label of labels.product) await expect(article.locator('.guide-body')).toContainText(label);
  for (const href of await article.locator('.guide-body a').evaluateAll(rows => rows.map(row => row.getAttribute('href') ?? ''))) {
    if (href.startsWith('#/walkthroughs/')) expect(ids.has(href.slice('#/walkthroughs/'.length)), `product → ${href}`).toBe(true);
  }
  console.log('Rendered Help guides', guides.length, 'internal links', links);
  const search = page.getByTestId('guide-search');
  await search.fill('Containers');
  await search.press('Enter');
  await expect(article).toHaveAttribute('data-guide-id', 'containers');
  await expect(page.getByTestId('guide-open-module')).toHaveText('Open Containers');
  await article.getByRole('link', { name: 'CI/CD' }).press('Enter');
  await expect(article).toHaveAttribute('data-guide-id', 'ci');
  await expect(page.getByTestId('guide-open-module')).toHaveText('Open CI/CD');
  await expect(article).toContainText('GitHub Actions');
  await expect(article).toContainText('Argo CD');
  await article.getByRole('link', { name: 'Containers' }).press('Enter');
  await expect(article).toHaveAttribute('data-guide-id', 'containers');
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 840 });
    await expect(article.locator('.guide-head h2')).toBeVisible();
    await expectNoHorizontalOverflow(page);
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
      if (process.env.OTTO_E2E_SHOTS) {
        await expect(page.getByText('Mock mode', { exact: true })).toBeHidden();
        await page.screenshot({
          path: test.info().outputPath(`containers-${width}-${colorScheme}.png`), animations: 'disabled',
        });
      }
    }
  }
});

test('F7: fresh profile can dismiss first-run checklist, open Help from sidebar, search unified terms, and return from IDE', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'F7 Onboarding');
  await ctx.dispose();
  await prepareFresh(page, wsId);

  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  // First run checks both terminal sessions and structured threads across
  // workspaces. A sibling spec can seed either list on the shared test daemon.
  await page.route(/\/api\/v1\/(?:workspaces\/[^/]+\/)?(?:runtime-)?sessions(?:\?|$)/, route =>
    route.request().method() === 'GET' ? route.fulfill({ json: [] }) : route.fallback());
  // Replayed thread events would also load other tests' sessions by ID,
  // independently of the empty list responses above.
  await page.routeWebSocket('**/ws/events*', () => {});

  await page.route('**/api/v1/auth/provider-accounts**', route => route.fulfill({ json: [] }));
  await page.route('**/api/v1/providers/models**', route => route.fulfill({ json: [] }));

  // Default landing stays Agents; fresh workspace shows first-run checklist with visible Dismiss skip path
  await page.goto('/#/');
  await expect(page.getByRole('heading', { name: 'Let’s launch your first agent' })).toBeVisible({ timeout: 20_000 });
  await expect(page.getByRole('button', { name: 'Start your first agent' })).toBeVisible();
  await page.getByRole('button', { name: 'Dismiss the getting-started guide' }).click();
  await expect(page.getByRole('heading', { name: 'Let’s launch your first agent' })).toHaveCount(0);
  await page.getByRole('button', { name: /^New session/ }).first().press('Enter');
  const session = page.getByRole('dialog', { name: 'New session' });
  await expect(session.getByRole('button', { name: 'Start session' })).toBeVisible();
  await taskEvidence(page, 'f7-first-agent');
  await session.getByRole('button', { name: 'Options', exact: true }).click();
  await expect(session.getByRole('radio', { name: 'No workspace' })).toBeVisible();
  await expect(session.getByLabel('Working folder', { exact: true })).toBeVisible();
  await session.getByRole('radio', { name: 'Thread', exact: true }).click();
  await expect(session.getByRole('button', { name: 'Start thread' })).toBeVisible();
  await session.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(session).toBeHidden();

  // Visible Help entry point in sidebar opens Getting started with unified terminology
  await page.getByRole('navigation', { name: 'Navigator' }).getByRole('button', { name: 'Help' }).click();
  await expect(page.locator('[data-testid="page-header"] h1')).toHaveText('Help', { timeout: 20_000 });
  const article = page.getByTestId('guide-article');
  await expect(article).toHaveAttribute('data-guide-id', 'getting-started');
  await expect(article).toContainText('Shared terms');
  await expect(article).toContainText('Session vs Thread');
  await expect(article).toContainText('Reports, groups, occurrences and review states');
  await expect(article.getByRole('link', { name: 'IDE', exact: true }).first()).toHaveAttribute('href', '#/walkthroughs/ide');
  await taskEvidence(page, 'f7-help-getting-started', true);

  // Searching unified security-report term finds IDE guide; Open IDE jumps there and Back returns to Help
  const search = page.getByTestId('guide-search');
  await search.fill('occurrence');
  const ideRow = page.getByRole('navigation', { name: 'Guides' }).locator('[data-guide="ide"]');
  await expect(ideRow).toBeVisible();
  await ideRow.click();
  await expect(article).toHaveAttribute('data-guide-id', 'ide');
  await expect(article).toContainText('Group vs occurrence:');
  await expect(article).toContainText('False positive');
  const term = article.getByRole('listitem').filter({ hasText: 'Group vs occurrence:' });
  await expect(term).toBeInViewport({ ratio: 0.99 });
  // Reading further down the page must win over the old search hit on Back.
  const section = article.getByRole('heading', { name: 'Tips and limits', exact: true });
  await section.evaluate(el => el.scrollIntoView({ block: 'center' }));
  const y = await section.evaluate(el => el.getBoundingClientRect().top);
  await page.getByRole('button', { name: 'Open IDE' }).press('Enter');
  await expect(page).toHaveURL(/#\/ide/);
  await expectNoHorizontalOverflow(page);

  await page.goBack();
  await expect(page).toHaveURL(/#\/walkthroughs\/ide/);
  await expect(article).toHaveAttribute('data-guide-id', 'ide');
  await expect(search).toHaveValue('occurrence');
  await expect.poll(() => section.evaluate((el, expected) =>
    Math.abs(el.getBoundingClientRect().top - expected), y)).toBeLessThan(3);
  await taskEvidence(page, 'f7-help-reading-restored');
  await expectNoHorizontalOverflow(page);
  expect(errors, errors.join('\n')).toEqual([]);
});

test('F7: Help links reach first connection, updated Home guide, and first saved report entry points with return paths', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'F7 Entry Points');
  await ctx.dispose();
  await prepareFresh(page, wsId);
  await page.addInitScript(() => localStorage.setItem('otto_firstrun_dismissed', '1'));
  // Saved items are shared across workspaces. Keep this first-use case empty
  // even if a sibling test has added a connection, section or Kafka cluster.
  for (const list of ['connections', 'connection-sections', 'brokers/clusters']) {
    await page.route(`**/workspaces/${wsId}/${list}`, route =>
      route.request().method() === 'GET' ? route.fulfill({ json: [] }) : route.fallback());
  }

  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  // Connections guide matches one-click open / info-button inspect and reaches visible New connection control
  await page.goto('/#/walkthroughs/connections');
  const article = page.getByTestId('guide-article');
  await expect(article).toHaveAttribute('data-guide-id', 'connections');
  await expect(article).toContainText('Click or tap a row once to open it. Use its info button to inspect');
  await page.getByRole('button', { name: 'Open Connections' }).click();
  await expect(page).toHaveURL(/#\/connections/);
  const empty = page.getByTestId('page-empty').filter({ hasText: 'No connections yet' });
  const first = empty.getByRole('button', { name: 'New connection', exact: true });
  await expect(first).toBeVisible({ timeout: 20_000 });
  await taskEvidence(page, 'f7-first-connection', true);
  await first.press('Enter');
  const connection = page.getByRole('dialog', { name: 'New connection' });
  await expect(connection.getByLabel('Paste a connection URI')).toBeVisible();
  await connection.getByRole('button', { name: 'MySQL', exact: true }).press('Enter');
  await expect(connection.getByRole('button', { name: /^Create connection/ })).toBeVisible();
  await taskEvidence(page, 'f7-first-connection-form');
  await connection.getByRole('button', { name: 'Cancel' }).click();
  await expect(connection).toBeHidden();
  await page.goBack();
  await expect(article).toHaveAttribute('data-guide-id', 'connections');

  // Home guide matches Working + Catch up + Timeline + PR review queue and reaches Home
  await page.goto('/#/walkthroughs/home');
  await expect(article).toHaveAttribute('data-guide-id', 'home');
  await expect(article).toContainText('Working, Next and Limits');
  await expect(article).toContainText('Catch up (on-demand)');
  await expect(article).toContainText('Timeline (on-demand)');
  await expect(article).toContainText('PR review queue');
  await page.getByRole('button', { name: 'Open Home' }).click();
  await expect(page).toHaveURL(/#\/home/);
  await expect(page.getByTestId('home-briefing-toggle')).toHaveAttribute('aria-selected', 'false');

  // Insights guide reaches visible first-report entry point
  await page.goto('/#/walkthroughs/insights');
  await expect(article).toHaveAttribute('data-guide-id', 'insights');
  await page.getByRole('button', { name: 'Open Insights' }).click();
  await expect(page).toHaveURL(/#\/insights/);
  await expect(page.locator('[data-testid="page-header"] h1')).toHaveText('Insights', { timeout: 20_000 });
  await expect(page.getByRole('button', { name: /Run yesterday’s report|Run now/ }).first()).toBeVisible();
  await taskEvidence(page, 'f7-first-report', true);

  // IDE security route exposes Back to IDE return path even when no named project is active yet
  await page.goto('/#/ide/security');
  const backToIde = page.getByRole('button', { name: 'Back to IDE' }).first();
  await expect(backToIde).toBeVisible({ timeout: 20_000 });
  await backToIde.click();
  await expect(page).toHaveURL(/#\/ide$/);
  await expectNoHorizontalOverflow(page);
  expect(errors, errors.join('\n')).toEqual([]);
});

test('F7: Getting started leads to an undetected project folder, a saved report and Back to IDE', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  try {
    const wsId = await seedWorkspace(ctx, base, 'Help project');
    const root = realpathSync(tempDir('otto-help-project-'));
    writeFileSync(join(root, 'sample.txt'), 'example\n');
    const name = 'Help example ' + Date.now();
    await prepareFresh(page, wsId);
    await page.route('**/ide/projects/scan-repos', r => r.fulfill({ status: 503, json: { message: 'Detection unavailable' } }));
    await page.goto('/#/walkthroughs/getting-started');
    const guide = page.getByTestId('guide-article');
    await guide.getByRole('link', { name: 'IDE', exact: true }).first().press('Enter');
    await expect(guide).toHaveAttribute('data-guide-id', 'ide');
    await expect(guide).toContainText('Use this folder');
    await expect(guide).toContainText('All folders');
    await page.getByRole('button', { name: 'Open IDE' }).press('Enter');
    const switcher = page.getByTestId('ide-target-switcher');
    await switcher.press('Enter');
    await page.getByTestId('ide-popover-top-new-project').press('Enter');
    const picker = page.getByRole('dialog', { name: 'New IDE project' });
    await picker.getByLabel('Project name', { exact: true }).fill(name);
    await picker.getByLabel('Project folder or parent directory').fill(root);
    await picker.getByRole('button', { name: 'Scan', exact: true }).press('Enter');
    await expect(picker.getByRole('button', { name: 'Retry' })).toBeVisible();
    await picker.getByRole('checkbox', { name: /All folders/ }).press('Space');
    await picker.getByRole('checkbox', { name: /Use this folder/ }).check();
    await taskEvidence(page, 'f7-first-project', true);
    const created = page.waitForResponse(r => r.request().method() === 'POST' && r.url().endsWith('/ide/projects'));
    await picker.getByRole('button', { name: /Create project/ }).press('Enter');
    const { project } = await (await created).json();
    await expect(switcher).toContainText(name);

    // Open a synthetic saved example. Do not run engines or launch agents in Help tests.
    await saveReport(ctx, { root, id: project.id, security: base + '/api/v1/ide/projects/' + project.id + '/security' }, report(1));
    await page.getByRole('button', { name: 'Security', exact: true }).press('Enter');
    await expect(page.getByRole('button', { name: 'Review history', exact: true })).toBeVisible();
    if (process.env.OTTO_TASK_SCREENSHOTS) await expect(page.locator('.toast-title').filter({ hasText: name })).toBeHidden();
    await taskEvidence(page, 'f7-saved-report', true);
    await page.getByRole('button', { name: 'Back to IDE' }).first().press('Enter');
    await expect(switcher).toContainText(name);
    await expect(page.getByTestId('ide-project-tree')).toBeVisible();
  } finally { await ctx.dispose(); }
});

for (const dir of ['ltr', 'rtl'] as const) {
  test('F7: the saved report toolbar keeps its title and reachable controls through resize ' + dir, async ({ page }) => {
    const { ctx, base } = await apiCtx();
    const name = 'Example report in a long project name ' + Date.now();
    try {
      const project = await createProject(ctx, base, name, 1);
      await saveReport(ctx, project, report(1));
      await taskTheme(page);
      await page.addInitScript(dir => localStorage.setItem('otto_direction', dir), dir);
      await openProject(page, project, name);
      await page.getByRole('button', { name: 'Security', exact: true }).click();
      await expect(page.getByRole('button', { name: 'Review history', exact: true })).toBeVisible();
    } finally { await ctx.dispose(); }
    await expect(page.locator('html')).toHaveAttribute('dir', dir);
    const bar = page.getByTestId('page-header').filter({ has: page.getByRole('heading', { name: 'Security', exact: true }) });
    const title = bar.locator('.ph-title-text');
    const primary = bar.getByRole('button', { name: 'Scan now', exact: true });
    const more = bar.getByRole('button', { name: 'More actions', exact: true });
    const settings = bar.getByRole('button', { name: 'Settings', exact: true });
    await expect(primary).toBeVisible();
    for (const width of [390, 1440, 320, 1280]) {
      const narrow = width < 640;
      if (narrow) {
        await expect(settings).toBeEnabled();
        await settings.focus();
        await expect(settings).toBeFocused();
      }
      await title.evaluate((label, expected) => {
        const firstFrame = new Promise<number[]>(resolve => {
          const evaluate = () => {
            if (innerWidth !== expected) return;
            removeEventListener('resize', evaluate);
            requestAnimationFrame(() => {
              const box = label.closest('header')!.querySelector('.ph-actions-wrap')!;
              // The scroll container includes focus-ring padding. Measure
              // actual hit targets at both edges, in either writing direction.
              const row = box.getBoundingClientRect();
              const clipped = Array.from(box.querySelectorAll('button'), button => {
                const b = button.getBoundingClientRect();
                return b.width ? Math.max(0, b.right - row.right, row.left - b.left) : 0;
              });
              resolve([label.scrollWidth - label.clientWidth, Math.ceil(Math.max(0, ...clipped))]);
            });
          };
          addEventListener('resize', evaluate);
        });
        Object.assign(label, { firstFrame });
      }, width);
      await page.setViewportSize({ width, height: 844 });
      const overflow = await title.evaluate(label => (label as HTMLElement & { firstFrame: Promise<number[]> }).firstFrame);
      expect.soft(overflow, 'first frame ' + width).toEqual([0, 0]);
      await expect.poll(() => title.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
      await expect(primary).toBeInViewport({ ratio: 0.99 });
      await expect(more).toBeInViewport({ ratio: 0.99 });
      await expect(bar.getByRole('button', { name: 'Back to IDE' })).toBeInViewport({ ratio: 0.99 });
      await taskEvidence(page, 'toolbar-' + dir + '-' + width);
      if (narrow) {
        await expect(more, 'focus follows collapsed action').toBeFocused();
        await more.press('Enter');
        const menu = page.getByRole('menu');
        await expectFullyInViewport(page, menu);
        await expect(menu.getByRole('menuitem', { name: 'Settings', exact: true })).toBeVisible();
        await page.keyboard.press('Escape');
        await expect(menu).toBeHidden();
      } else {
        await expect(settings).toBeVisible();
      }
    }
  });
}

test('F7: the first IDE hint on a phone points to Files and the project switcher', async ({ page }) => {
  await taskTheme(page);
  await stubTourFilm(page);
  await page.setViewportSize({ width: 390, height: 840 });
  await page.routeWebSocket('**/ws/events*', () => {});
  const root = '/example/Scratches';
  await page.route('**/api/v1/git/repos/resolve**', route => route.fulfill({ json: [] }));
  await page.route('**/api/v1/scratches', route => route.fulfill({ json: { root } }));
  await page.route('**/api/v1/workspaces', route => route.fulfill({ json: [] }));
  await page.route('**/api/v1/ide/**', route => {
    const path = new URL(route.request().url()).pathname;
    if (path.endsWith('/projects')) return route.fulfill({ json: { projects: [] } });
    if (path.endsWith('/fs/tree')) return route.fulfill({ json: { root, path: root, entries: [] } });
    if (path.endsWith('/fs/watch')) return route.fulfill({ json: { watched: [] } });
    return route.fulfill({ json: [] });
  });
  await page.goto('/#/walkthroughs/ide');
  const article = page.getByTestId('guide-article');
  await expect(article).toContainText('On a phone, tap Files');
  await page.getByRole('button', { name: 'Open IDE', exact: true }).click();
  await expect(page.getByText(/Tap Files, then open Scratches/)).toBeVisible();
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeHidden();
  await taskEvidence(page, 'first-ide-hint');
  await page.getByRole('button', { name: 'Back to Files' }).click();
  await expect(switcher).toContainText('Scratches');
  await expectFullyInViewport(page, switcher);
  await switcher.click();
  await expect(page.getByTestId('ide-popover-top-new-project')).toBeVisible();
  await taskEvidence(page, 'first-ide-switcher');
});
