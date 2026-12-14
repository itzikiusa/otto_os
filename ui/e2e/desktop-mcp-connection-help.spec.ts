import { test, expect, type Locator, type Page } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

test('Help finds manual local bridge recovery without opening an MCP connection', async ({ page }) => {
  const requests: string[] = [];
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.removeItem('otto_scheme');
  });
  await page.route('**/api/v1/mcp/http*', request => {
    requests.push(request.request().method());
    return request.abort();
  });
  await page.route('**/walkthroughs/resolve**', route => route.fulfill({ status: 503, body: '' }));
  await page.route(/otto-tour[^/]*\.(mp4|jpg|webp)(\?(?!import)|$)/, route => route.abort('internetdisconnected'));
  await page.goto('/#/walkthroughs/getting-started');
  const search = page.getByTestId('guide-search');
  await search.fill('stopped helper');
  const result = page.getByRole('navigation', { name: 'Guides' }).locator('[data-guide="mcp"]');
  await expect(result).toBeVisible();
  await result.press('Enter');
  const article = page.getByTestId('guide-article');
  await expect(article).toHaveAttribute('data-guide-id', 'mcp');
  const recovery = article.getByRole('heading', { name: 'Reconnect after an update' });
  await expect(recovery).toBeVisible();
  await expect(article).toContainText('A running helper retries');
  await expect(article).toContainText('idle during the restart');
  await expect(article).toContainText('Tools listed but disconnected');
  await expect(article).toContainText('Before repeating an interrupted action');
  await expect(article).toContainText('Bridge closed after update');
  await expect(article).toContainText('Reconnect Otto');
  await expect(article).toContainText('Interactive Claude Code');
  await expect(article).toContainText('codex resume');
  await expect(article).toContainText('scripted clients');
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 844 });
    await recovery.evaluate(el => {
      // Leave one line above the heading instead of aligning a fractional
      // text box exactly to the scroller's integer clipping boundary.
      el.scrollIntoView({ block: 'start', behavior: 'instant' });
      el.closest('main')!.scrollTop -= el.getBoundingClientRect().height;
    });
    await expect(recovery).toBeInViewport({ ratio: 0.99 });
    await expectNoHorizontalOverflow(page);
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
      if (process.env.OTTO_E2E_SHOTS) await page.screenshot({
        path: test.info().outputPath(`help-${width}-${colorScheme}.png`), animations: 'disabled',
      });
    }
  }
  expect(requests).toEqual([]);
});

async function frameControls(page: Page, panel: Locator, state: string, width: number, scheme: string) {
  const shots = process.env.OTTO_E2E_SHOTS;
  const capture = async (part: string) => {
    if (shots) await page.screenshot({
      path: `${shots}/${test.info().project.name}-${state}-${width}-${scheme}-${part}.png`, animations: 'disabled', scale: 'css',
    });
  };
  // A tall details element cannot fit between the tab bar and the bottom
  // navigation. An element screenshot can also crop the fixed chrome.
  const edge = async (target: Locator, side: 'start' | 'end') => {
    await target.evaluate((el, block) => {
      el.scrollIntoView({ block, behavior: 'instant' });
      el.closest('.page-body')!.scrollTop += block === 'start' ? -8 : 8;
    }, side);
  };
  const clear = async (target: Locator) => {
    await expect(target).toBeInViewport({ ratio: 0.99 });
    await expect.poll(() => target.evaluate(el => {
      const r = el.getBoundingClientRect();
      const body = el.closest('.page-body')!.getBoundingClientRect();
      const header = document.querySelector('[data-testid="page-header"]')!.getBoundingClientRect();
      const bottom = document.querySelector('.bottomnav')?.getBoundingClientRect().top ?? innerHeight;
      const x = r.left + r.width / 2;
      return r.top >= Math.max(header.bottom, body.top) - 1 && r.bottom <= Math.min(bottom, body.bottom) + 1 &&
        [r.top + 2, r.bottom - 2].every(y => el.contains(document.elementFromPoint(x, y)));
    }), { message: 'Control clears the fixed header and bottom navigation' }).toBe(true);
  };
  const heading = panel.locator('summary');
  const transport = panel.getByLabel('Client transport');
  const copy = panel.getByRole('button', { name: 'Copy connection summary' });
  if (width === 390) {
    await expect(page.getByTestId('page-header')).toBeInViewport({ ratio: 0.99 });
    await expect(page.locator('.bottomnav')).toBeInViewport({ ratio: 0.99 });
    // WebKit can ignore min-height on a native select. Check rendered controls.
    await expect.poll(() => panel.locator('select, input, button').evaluateAll(els =>
      els.every(el => el.getBoundingClientRect().height >= 44))).toBe(true);
  }
  await edge(heading, 'start');
  await clear(heading);
  await clear(panel.locator('label').filter({ hasText: 'Client transport' }));
  await transport.focus();
  await expect(transport).toBeFocused();
  await clear(transport);
  await capture('fields');
  await edge(copy, 'end');
  await copy.focus();
  await expect(copy).toBeFocused();
  await clear(copy);
  await copy.click({ trial: true });
  await capture('summary');
}

async function verify(page: Page, panel: Locator, state: string) {
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 850 });
    await expect(panel).toBeVisible();
    await expect.poll(() => panel.evaluate(el => el.scrollWidth <= el.clientWidth + 1 &&
      el.getBoundingClientRect().right <= innerWidth + 1 && el.getBoundingClientRect().left >= -1)).toBe(true);
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
      const { violations } = await new AxeBuilder({ page }).include('[data-testid=mcp-connection-help]')
        .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).analyze();
      expect(violations.filter(v => ['critical', 'serious'].includes(v.impact ?? '')).map(v => v.id)).toEqual([]);
      await frameControls(page, panel, state, width, colorScheme);
    }
  }
  await page.setViewportSize({ width: 1280, height: 850 });
}

test('setup explains which Mac to check without probing the client or changing settings', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const id = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, id);
  let calls = 0;
  await page.route('**/api/v1/mcp/http*', route => { calls++; return route.abort(); });
  page.on('request', req => {
    if (/\/api\/v1\/(settings|mcp\/otto-server)$/.test(req.url()) && req.method() !== 'GET') calls++;
  });
  await page.goto('/#/mcp/otto');
  await expect(page.getByPlaceholder('Search tools…')).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('mcp-expose-toggle').press('Enter');
  const help = page.getByTestId('mcp-connection-help');
  await help.locator('summary').press('Enter');
  const tip = help.locator('p[aria-live=polite]');
  const transport = help.getByLabel('Client transport');
  const symptom = help.getByLabel('Client symptom');
  for (const [mode, text] of [['direct', 'Direct HTTP uses no helper'], ['paired', 'Remote computers'], ['local', 'same Mac']]) {
    await transport.selectOption(mode);
    await expect(symptom).toHaveValue('unknown');
    await expect(tip).toContainText(text);
    await symptom.selectOption('setup');
    await expect(tip).toContainText(text);
    await verify(page, help, 'setup-' + mode);
  }
  await symptom.selectOption('refused');
  await expect(tip).toContainText('Reconnect the local helper');
  await expect(tip).toContainText('If the client was idle');
  await expect(tip).not.toContainText('HTTPS');
  await symptom.selectOption('stale');
  await expect(tip).toContainText('affected session in /mcp');
  const check = help.getByLabel('Otto tools in the affected client');
  await check.selectOption('visible');
  const report = help.getByTestId('mcp-connection-summary');
  await expect(report).toContainText('Reported symptom · Tools listed but disconnected');
  await expect(report).toContainText('Reported client tool list · Tools visible');
  await expect(help).toContainText('Before repeating an interrupted action');
  await verify(page, help, 'stale-local');
  await transport.selectOption('direct');
  await symptom.selectOption('stale');
  await expect(check).toHaveValue('');
  await expect(tip).not.toContainText('Bridge closed');
  expect(calls).toBe(0);
});

test('connection help keeps client symptoms separate from local catalog status through outage and retry', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const id = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (text: string) => {
      document.body.dataset.summary = text;
    } } });
  }, id);
  let failed = false;
  let writes = 0;
  page.on('request', req => {
    if (/\/api\/v1\/(settings|mcp\/(otto-server|http))$/.test(req.url()) && req.method() !== 'GET') writes++;
  });
  await page.route('**/api/v1/mcp/otto-server', route => failed
    ? route.fulfill({ status: 400, json: { error: 'example-private-detail' } })
    : route.continue());
  await page.goto('/#/mcp/otto');
  const expose = page.getByTestId('mcp-expose-toggle');
  // The catalog and rules load independently above the disclosure. Wait for
  // the loaded page and use the keyboard so layout shifts cannot move a click.
  await expect(page.getByPlaceholder('Search tools…')).toBeVisible({ timeout: 20000 });
  await expose.press('Enter');
  await expect(expose).toHaveAttribute('aria-expanded', 'true');
  const help = page.getByTestId('mcp-connection-help');
  const summary = page.getByTestId('mcp-connection-summary');
  await help.locator('summary').press('Enter');
  await help.getByLabel('Client transport').selectOption('direct');
  await expect(help.getByLabel('Client symptom').locator('option[value=closed]')).toHaveCount(0);
  await help.getByLabel('Client symptom').selectOption('unsupported');
  await expect(help).toContainText('installed client version');
  await help.getByLabel('Client symptom').selectOption('negotiation');
  const elapsed = help.getByLabel('Client elapsed time', { exact: false });
  const connected = help.getByLabel('Last client success', { exact: false });
  const copy = help.getByRole('button', { name: 'Copy connection summary' });
  await elapsed.fill('-5');
  await expect(copy).toBeDisabled();
  await elapsed.fill('5000');
  await connected.fill('2100-01-02T13:04');
  await expect(copy).toBeDisabled();
  await connected.fill('2024-01-02T13:04');
  await expect(copy).toBeEnabled();
  const time = await page.evaluate(() => new Date('2024-01-02T13:04').toISOString().slice(0, 19).replace('T', ' ') + ' UTC');
  await expect(summary).toContainText('Reported phase · Initialization · 5000 ms');
  await expect(summary).toContainText('Reported last client connection\n' + time);
  await expect(summary).toContainText(/Succeeded · \d+ ms/);
  await expect(summary).toContainText('negotiation · Unverified');
  const before = (await summary.innerText()).split('Last successful catalog read\n')[1].split('\n')[0];
  expect(before).toMatch(/ UTC$/);
  await verify(page, help, 'negotiation');
  await help.getByLabel('Client symptom').selectOption('refused');
  await expect(help).toContainText('localhost points back to the client');
  await expect(elapsed).toHaveValue('');
  await expect(summary).toContainText('Reported phase · Connection · Unknown');
  await elapsed.fill('250');
  await help.getByLabel('Client symptom').selectOption('negotiation');
  await expect(elapsed).toHaveValue('5000');
  await help.getByLabel('Client symptom').selectOption('refused');
  await expect(elapsed).toHaveValue('250');
  await expect(help).toContainText('Changing transport clears');
  await help.getByRole('button', { name: 'Copy connection summary' }).click();
  await expect(page.locator('body')).toHaveAttribute('data-summary', await summary.textContent() ?? '');
  // A stacked copy confirmation would mask the bottom of the phone capture.
  await expect(page.locator('.toast').filter({ hasText: 'Connection summary copied' })).toHaveCount(0);
  failed = true;
  await page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Refresh', exact: true }).click();
  await expect(page.getByTestId('mcp-outage')).toBeVisible();
  await expect(help.getByLabel('Client symptom')).toHaveValue('refused');
  await expect(summary).toContainText('Failed');
  await expect(summary).toContainText(before);
  await expect(summary).not.toContainText('example-private-detail');
  await expect(summary).toContainText('Reported phase · Connection · 250 ms');
  await expect(summary).toContainText('Reported last client connection\n' + time);
  await verify(page, help, 'outage');
  await copy.press('Enter');
  await expect(page.locator('body')).toHaveAttribute('data-summary', await summary.textContent() ?? '');
  failed = false;
  await page.getByTestId('mcp-outage').getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByTestId('mcp-outage')).toHaveCount(0);
  await expect(help).toBeVisible();
  await expect(help.getByLabel('Client symptom')).toHaveValue('refused');
  await expect(summary).toContainText('Succeeded');
  await expect(elapsed).toHaveValue('250');
  await help.getByLabel('Client transport').selectOption('paired');
  await expect(help.getByLabel('Client symptom')).toHaveValue('unknown');
  await expect(elapsed).toHaveValue('');
  await expect(connected).toHaveValue('');
  await help.getByLabel('Client symptom').selectOption('closed');
  await expect(summary).toContainText('Paired remote bridge');
  await expect(summary).toContainText('Reported phase · Reconnect · Unknown');
  await expect(summary).not.toContainText(time);
  expect(writes).toBe(0);
});

test('initial catalog retry keeps the open client report without expanding setup', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.removeItem('otto_scheme');
  });
  // Install this fixture after Otto's in-memory mock, before the first catalog read.
  await page.goto('/#/walkthroughs/getting-started');
  await expect(page.getByTestId('guide-search')).toBeVisible();
  // The delayed fixture-only notice can cover Copy at phone width. Dismiss
  // just that notice before measuring the controls against the fixed chrome.
  const notice = page.locator('.toast').filter({ hasText: 'Mock mode' });
  await notice.getByRole('button', { name: 'Dismiss', exact: true }).click();
  await expect(notice).toHaveCount(0);
  await page.evaluate(() => {
    const mock = window.fetch;
    let reads = 0;
    window.fetch = async (input, init) => {
      const path = new URL(input instanceof Request ? input.url : String(input), location.href).pathname;
      if (path.endsWith('/mcp/http') || (path.includes('/mcp/') && (init?.method ?? 'GET') !== 'GET')) {
        document.body.dataset.unexpectedMcp = 'true';
        return Response.json({}, { status: 405 });
      }
      if (path.endsWith('/mcp/session-attach')) return Response.json({ attached: false });
      if (path.endsWith('/mcp/auto-approve')) return Response.json({ rules: [] });
      if (path.endsWith('/mcp/gateway/tools')) return Response.json({ tools: [] });
      if (!path.endsWith('/mcp/otto-server')) return mock(input, init);
      document.body.dataset.catalogReads = String(++reads);
      return !document.body.dataset.restored ? Response.json({ error: 'Catalog unavailable' }, { status: 503 })
        : Response.json({ enabled: false, tools: [], has_token: false });
    };
    location.hash = '#/mcp/otto';
  });
  const panel = page.getByTestId('mcp-connection-help');
  const report = page.getByTestId('mcp-connection-summary');
  const setup = page.getByTestId('mcp-expose-toggle');
  await panel.locator('summary').press('Enter');
  await panel.getByLabel('Client transport').selectOption('direct');
  await panel.getByLabel('Client symptom').selectOption('reconnecting');
  await panel.getByLabel('Client elapsed time').fill('1900');
  await expect(report).toContainText('Otto catalog read · Failed');
  const reads = await page.evaluate(() => {
    document.body.dataset.restored = 'true';
    return Number(document.body.dataset.catalogReads);
  });
  await page.getByTestId('mcp-outage').getByRole('button', { name: 'Retry' }).press('Enter');
  await expect(setup).toHaveAttribute('aria-expanded', 'false');
  await expect(report).toBeVisible();
  await expect(report).toBeInViewport();
  await expect(report).toContainText('Otto catalog read · Succeeded');
  await expect(report).toContainText('External tools · Disabled');
  await expect(report).toContainText('Reported phase · Reconnect · 1900 ms');
  await expect(report).toContainText('Client connection and negotiation · Unverified');
  await verify(page, panel, 'initial-recovery');
  await panel.locator('summary').press('Enter');
  await expect(report).toBeHidden();
  await expect(panel.locator('summary')).toBeFocused();
  await setup.press('Enter');
  await panel.locator('summary').press('Enter');
  await expect(report).toBeVisible();
  await expect(report).toContainText('Reported phase · Reconnect · 1900 ms');
  await expect(page.locator('body')).toHaveAttribute('data-catalog-reads', String(reads + 1));
  await expect(page.locator('body')).not.toHaveAttribute('data-unexpected-mcp', 'true');
});

test('two diagnostic views keep interruption reports separate through reload and recovery', async ({ page, context }) => {
  const { ctx, base } = await apiCtx();
  const id = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await context.addInitScript(ws => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, id);
  const other = await context.newPage();
  let clientCalls = 0;
  await context.route('**/api/v1/mcp/http*', route => { clientCalls++; return route.abort(); });
  let catalogAvailable = true;
  let reads = 0;
  await other.route('**/api/v1/mcp/otto-server', route => {
    reads++;
    return catalogAvailable ? route.continue()
      : route.fulfill({ status: 503, json: { error: 'Simulated catalog interruption' } });
  });
  const help = (p: Page) => p.getByTestId('mcp-connection-help');
  const open = async (p: Page, transport: string) => {
    await p.goto('/#/mcp/otto');
    await expect(p.getByPlaceholder('Search tools…')).toBeVisible({ timeout: 20_000 });
    await p.getByTestId('mcp-expose-toggle').press('Enter');
    await help(p).locator('summary').press('Enter');
    await help(p).getByLabel('Client transport').selectOption(transport);
  };
  try {
    await open(page, 'local');
    await help(page).getByLabel('Client symptom').selectOption('closed');
    await expect(help(page)).toContainText('Before repeating an interrupted action');
    await help(page).getByLabel('Otto tools in the affected client').selectOption('visible');
    await expect(help(page)).toContainText('Reported client tool list · Tools visible');
    await open(other, 'direct');
    const symptom = help(other).getByLabel('Client symptom');
    const report = other.getByTestId('mcp-connection-summary');
    await symptom.selectOption('reconnecting');
    const check = help(other).getByLabel('Otto tools in the affected client');
    await expect(check).toHaveValue('');
    await check.selectOption('missing');
    await expect(report).toContainText('Reported client tool list · Tools missing');
    await expect(report).toContainText('Reported phase · Reconnect');
    const original = await report.innerText();
    const initialReads = reads;
    // A reload is a local page restart only. The other client’s connection
    // is not probed and its observations must not be reloaded or discarded.
    await page.reload();
    await expect(page.getByPlaceholder('Search tools…')).toBeVisible();
    expect(await report.innerText()).toBe(original);
    expect(reads).toBe(initialReads);
    await page.getByTestId('mcp-expose-toggle').press('Enter');
    await help(page).locator('summary').press('Enter');
    await expect(help(page).getByLabel('Client transport')).toHaveValue('unknown');
    await expect(help(page).getByLabel('Client symptom')).toHaveValue('unknown');

    await symptom.selectOption('changed');
    await expect(check).toHaveValue('');
    await expect(help(other)).toContainText('confirm the change');
    await expect(report).toContainText('Reported phase · Setup');
    catalogAvailable = false;
    await symptom.selectOption('unavailable');
    await check.selectOption('missing');
    const observation = (await report.innerText()).split('Otto catalog read')[0];
    await other.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true }).click();
    await other.getByRole('menuitem', { name: 'Refresh', exact: true }).click();
    await expect(report).toContainText('Otto catalog read · Failed');
    await expect(report).toContainText('Host unavailable');
    await expect(page.getByTestId('mcp-connection-summary')).toContainText('Otto catalog read · Succeeded');
    await verify(other, help(other), 'unavailable');
    catalogAvailable = true;
    const start = performance.now();
    await other.getByTestId('mcp-outage').getByRole('button', { name: 'Retry' }).click();
    await expect(report).toContainText('Otto catalog read · Succeeded');
    console.log('MCP fixture local catalog recovery (ms)', Math.round(performance.now() - start));
    await expect(report).toContainText('Host unavailable');
    const restored = reads;
    expect((await report.innerText()).split('Otto catalog read')[0]).toBe(observation);
    await expect(check).toHaveValue('missing');
    await check.selectOption('visible');
    await expect(report).toContainText('Reported client tool list · Tools visible');
    await expect(report).toContainText('Client connection and negotiation · Unverified');
    await verify(other, help(other), 'client-checked');
    await symptom.selectOption('denied');
    await expect(report).toContainText('Reported phase · Access');
    await expect(help(other)).toContainText('Stop retrying this connection');
    await expect(help(page).getByLabel('Client symptom')).toHaveValue('unknown');
    await verify(other, help(other), 'denied');
    expect(reads).toBe(restored);
    expect(clientCalls).toBe(0);
  } finally { await other.close(); }
});
