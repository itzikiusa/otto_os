import { test, expect, type Locator, type Page } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { openPage, showThreadList } from './helpers';
import { seedCardRepo, stubForge } from './git-commit-card-fixture';

test.use({ serviceWorkers: 'block' });

test.beforeEach(async ({}, info) => {
  test.skip(!['iphone-se', 'iphone-portrait', 'android-phone', 'ipad-portrait'].includes(info.project.name), 'touch layouts');
});

async function mock(page: Page, path: string) {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_nav_all_ws', '1');
  });
  await page.goto('/#/' + path);
}

// WebKit's automation protocol cannot swipe. Dispatch the same touch lists
// on both engines and exercise Chromium's native touch pipeline below too.
async function swipe(target: Locator, mode = 'pull', kind = '') {
  return target.evaluate((owner, { mode, kind }) => {
    const node = kind ? document.createElement(kind === 'draft' ? 'textarea' : 'div') : owner;
    if (kind) {
      node.setAttribute('class', kind);
      node.textContent = 'Reading this row';
      if (kind === 'menu') node.setAttribute('role', 'menu');
      if (kind === 'nested') node.style.cssText = 'overflow: auto; height: 2px; flex: none';
      if (kind === 'mid-list') node.style.cssText = 'height: 1400px; flex: none';
      owner.prepend(node);
      if (kind === 'selection') window.getSelection()!.selectAllChildren(node);
      if (kind === 'mid-list') {
        owner.scrollTop = 80;
        if (!owner.scrollTop) throw new Error('Fixture did not scroll');
      }
    }
    const touch = (type: string, dy: number, dx = 0) => {
      const e = new Event('touch' + type, { bubbles: true, cancelable: true, composed: true });
      const finger = { identifier: 3, clientX: 100 + dx, clientY: 100 + dy };
      Object.assign(e, { touches: type === 'end' ? [] : [finger], changedTouches: [finger] });
      node.dispatchEvent(e);
      return e.defaultPrevented;
    };
    touch('start', 0);
    touch('move', 12, mode === 'horizontal' ? 22 : 0);
    touch('move', mode === 'short' ? 40 : 108, mode === 'diagonal' ? 95 : 0);
    if (mode === 'keyboard') document.documentElement.dataset.kb = 'open';
    if (mode === 'cancel') touch('cancel', 108);
    if (mode === 'retract') touch('move', 16);
    if (mode === 'second') document.body.dispatchEvent(Object.assign(new Event('touchstart', { bubbles: true }), { touches: [{ identifier: 3 }, { identifier: 4 }] }));
    const consumed = touch('end', 108);
    if (mode === 'keyboard') delete document.documentElement.dataset.kb;
    if (kind) {
      node.remove();
      owner.scrollTop = 0;
      window.getSelection()?.removeAllRanges();
    }
    return consumed;
  }, { mode, kind });
}

test('only a deliberate top pull refreshes Threads, once, without Git or navigation', async ({ page, browserName }) => {
  const standalone = test.info().project.name === 'iphone-portrait';
  if (standalone) await page.addInitScript(() => {
    Object.defineProperty(navigator, 'standalone', { get: () => true });
    const match = window.matchMedia.bind(window);
    window.matchMedia = q => match(q === '(display-mode: standalone)' ? 'all' : q);
  });
  await mock(page, 'home');
  await page.waitForFunction(() => '__mockRuntime' in window);
  await page.evaluate(longList => {
    const api = (window as unknown as { __mockRuntime: { seed: (r: object) => void } }).__mockRuntime;
    // Newest started first, whatever it does: the past work is older than the working thread.
    const past = new Date(Date.now() - 86_400_000).toISOString();
    if (longList) for (let i = 0; i < 30; i++) api.seed({ id: 'old-' + i, title: 'Past work ' + i, last_active_at: past });
    api.seed({ id: 'rt_refresh', title: 'Refreshing the inbox', status: 'working' });
    location.hash = '#/threads';
  }, standalone);
  await showThreadList(page);
  const owner = page.locator('.th-scroll[data-pull-refresh]');
  const row = owner.getByTestId('thread-row-rt_refresh').first();
  await expect(row).toContainText('Working');
  if (standalone) expect(await owner.evaluate(n => n.scrollHeight > n.clientHeight)).toBe(true);
  const url = page.url();
  type RecordReads = { reads: string[]; release: () => void };
  await page.evaluate(() => {
    const fetch = window.fetch.bind(window);
    const reads: string[] = [];
    const gate = new Promise<void>(release => Object.assign(window, { reads, release }));
    window.fetch = async (input, init) => {
      const path = String(input).split('/api/v1/')[1];
      // Ignore independent startup/background reads. The callback runs
      // synchronously after the release changes this pane to busy.
      if (path && document.querySelector('.th-scroll[data-pull-refresh=busy]')) {
        reads.push(path);
        if (path === 'runtime-sessions') {
          await gate;
          const rows = await (await fetch(input, init)).json();
          Object.assign(rows.find((r: { id: string }) => r.id === 'rt_refresh'), {
            status: 'idle', last_sequence: 12, last_active_at: new Date().toISOString(), title: 'Completed while refreshing',
          });
          return Response.json(rows);
        }
      }
      return fetch(input, init);
    };
  });
  const reads = () => page.evaluate(() => (window as unknown as RecordReads).reads.filter(p => p === 'runtime-sessions' || /^(repos\/[^/]+\/status|workspaces\/[^/]+\/repos)/.test(p)));
  for (const mode of ['short', 'horizontal', 'diagonal', 'retract', 'second', 'keyboard', 'cancel']) {
    expect(await swipe(owner, mode), mode).toBe(false);
    await expect(owner).toHaveAttribute('data-pull-refresh', 'idle');
  }
  for (const kind of ['xterm', 'cm-editor', 'leaflet-container', 'bottom-sheet', 'nested', 'draft', 'menu', 'selection', 'mid-list']) {
    expect(await swipe(owner, 'pull', kind), kind).toBe(false);
  }
  expect(await reads()).toEqual([]);
  if (browserName === 'chromium') {
    const box = (await owner.boundingBox())!;
    const client = await page.context().newCDPSession(page);
    for (const dy of [0, 18, 60, 100, 140]) {
      await client.send('Input.dispatchTouchEvent', {
        type: dy ? 'touchMove' : 'touchStart', touchPoints: [{ x: box.x + box.width / 2, y: box.y + 22 + dy }],
      });
    }
    await expect(owner).toHaveAttribute('data-pull-refresh', 'armed');
    await client.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    await client.detach();
  } else expect(await swipe(owner)).toBe(true);
  await expect(owner).toHaveAttribute('data-pull-refresh', 'busy');
  await expect(page.locator('.pull-refresh-status')).toHaveText('Refreshing…');
  const heading = owner.locator('[data-testid^="threads-workspace-"] .if-name').first();
  const textEnd = await heading.evaluate(n => {
    const range = document.createRange();
    range.selectNodeContents(n);
    return range.getBoundingClientRect().right;
  });
  expect((await page.locator('.pull-refresh-status').boundingBox())!.x).toBeGreaterThan(textEnd);
  const shots = process.env.OTTO_E2E_SHOTS;
  if (shots) await page.locator('.toast').filter({ hasText: 'Mock mode' }).getByLabel('Dismiss').evaluateAll(nodes => {
    for (const node of nodes) (node as HTMLElement).click();
  });
  if (shots) for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
    await page.screenshot({ path: join(shots, 'refresh-' + test.info().project.name + '-' + colorScheme + '.png'), scale: 'css' });
  }
  expect(await swipe(owner)).toBe(false);
  expect(await reads()).toEqual(['runtime-sessions']);
  await page.evaluate(() => (window as unknown as RecordReads).release());
  await expect(owner).toHaveAttribute('data-pull-refresh', 'idle');
  expect(await reads()).toEqual(['runtime-sessions']);
  expect(page.url()).toBe(url);
  await expect(row).toContainText('Completed while refreshing');
  await expect(row).not.toContainText('Working');
  await row.locator('.tr-main').tap();
  const composer = page.getByTestId('runtime-composer');
  await composer.fill('Keep my draft');
  const transcript = page.locator('.rt-scroll');
  const scroll = await transcript.evaluate(n => n.scrollTop);
  expect(await swipe(transcript)).toBe(false);
  expect(await transcript.evaluate(n => n.scrollTop)).toBe(scroll);
  await expect(composer).toHaveValue('Keep my draft');
  expect(await reads()).toEqual(['runtime-sessions']);
});

test('Changes re-reads only local status and keeps the draft', async ({ page }, info) => {
  const repo = await seedCardRepo('e2e-refresh-' + info.project.name);
  await stubForge(page);
  await openPage(page, 'git/' + repo.id);
  const owner = page.locator('.wp-scroll[data-pull-refresh]');
  const wip = page.locator('.wip-row');
  await expect(wip).toBeVisible();
  await wip.tap();
  await expect(owner).toBeVisible({ timeout: 15_000 });
  const subject = page.getByTestId('commit-card').locator('.subject-input');
  await subject.fill('A pending draft');
  expect(await swipe(subject)).toBe(false);
  await subject.blur();
  const calls: string[] = [];
  page.on('request', req => {
    const url = new URL(req.url());
    if (url.pathname.startsWith('/api/v1/repos/') && (req.method() !== 'GET' || url.searchParams.get('fresh'))) {
      calls.push(req.method() + ' ' + url.pathname + url.search);
    }
  });
  writeFileSync(join(repo.dir, 'added.txt'), 'new file');
  expect(await swipe(owner)).toBe(true);
  await expect(owner).toContainText('added.txt');
  await expect(subject).toHaveValue('A pending draft');
  expect(calls).toEqual(['GET /api/v1/repos/' + repo.id + '/status?fresh=true']);
});

test('Sessions menu and pull refresh visible groups, retaining rows when one fails', async ({ page }) => {
  await mock(page, 'home');
  await page.waitForFunction(() => '__mockRuntime' in window);
  await page.evaluate(() => {
    const api = (window as unknown as { __mockRuntime: { seed: (r: object) => void } }).__mockRuntime;
    api.seed({ id: 'rt_agent', title: 'A visible structured thread' });
    location.hash = '#/agents';
  });
  const pane = page.getByTestId('agents-inbox');
  const owner = pane.locator('.side-pane-body[data-pull-refresh]');
  const own = page.getByTestId('agents-status-ses_claude1');
  const other = page.getByTestId('agents-status-ses_other');
  await expect(owner).toBeVisible();
  await expect(page.getByTestId('agents-status-rt_agent')).toBeVisible();
  await expect(own).toHaveText('Working');
  type Feed = { waiting: boolean; fail: boolean; threadReads: number };
  await page.evaluate(() => {
    const real = window.fetch.bind(window);
    const feed: Feed = { waiting: true, fail: false, threadReads: 0 };
    Object.assign(window, { feed });
    window.fetch = async (input, init) => {
      const path = String(input).split('/api/v1/')[1] ?? '';
      if (path === 'runtime-sessions') feed.threadReads++;
      const own = path.startsWith('workspaces/wsp_otto/sessions?') && !path.includes('archived=true');
      const other = path.startsWith('sessions?archived=false&foreground=true');
      if (!own && !other) return real(input, init);
      if (other && feed.fail) return Response.json({ message: 'offline' }, { status: 503 });
      const sessions = await (await real(input, init)).json();
      const agent = sessions.find((s: { id: string }) => s.id === 'ses_claude1');
      if (agent) {
        agent.prompt_waiting = feed.waiting;
        agent.status = feed.waiting ? 'idle' : 'working';
        if (other) sessions.push({ ...agent, id: 'ses_other', workspace_id: 'wsp_casino', title: 'claude #2' });
      }
      return Response.json(sessions);
    };
  });
  const feed = (patch: Partial<Feed>) => page.evaluate(p => Object.assign((window as unknown as { feed: Feed }).feed, p), patch);
  const menu = async () => {
    await page.getByRole('button', { name: /^(Sessions actions|More actions)$/ }).first().tap();
    await page.getByRole('menuitem', { name: 'Refresh sessions' }).tap();
  };
  expect(await swipe(owner)).toBe(true);
  await expect(own).toHaveText('Needs you');
  await expect(other).toHaveText('Needs you');
  await expect(owner).toHaveAttribute('data-pull-refresh', 'idle');
  expect((await feed({ waiting: false })).threadReads).toBe(1);
  await menu();
  await expect(own).toHaveText('Working');
  await expect(other).toHaveText('Working');
  expect((await feed({ fail: true })).threadReads).toBe(2);
  await page.getByTestId('agents-sort-toggle').tap();
  await page.getByRole('menuitemcheckbox', { name: 'Hide threads' }).tap();
  await expect(page.getByTestId('agents-hide-threads-note')).toBeVisible();
  await menu();
  await expect(other).toHaveText('Stale');
  await expect(own).toHaveText('Working');
  const error = pane.getByTestId('load-stale');
  await expect(error).toContainText('other workspaces');
  await feed({ fail: false });
  await error.getByRole('button', { name: 'Retry' }).tap();
  await expect(other).toHaveText('Working');
  await expect(error).toHaveCount(0);
  expect((await feed({})).threadReads).toBe(2);
});

test('a same-width resize before focus keeps the New thread header still through ten edits', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await mock(page, 'threads/new');
  const draft = page.getByLabel('Opening prompt for new thread');
  await expect(draft).toBeVisible();
  await draft.blur();
  await page.setViewportSize({ width: 390, height: 380 });
  const root = page.locator('html');
  await expect(root).toHaveCSS('--app-h', '380px');
  const header = page.locator('.page-header-bar').first();
  await expect(header).toBeVisible();
  const y = (await header.boundingBox())!.y;
  for (let i = 0; i < 10; i++) {
    await draft.focus();
    // A visual viewport update while focused runs the same synchronisation
    // as the delayed keyboard recheck without slowing the spec by 400ms/tap.
    await page.evaluate(() => window.visualViewport!.dispatchEvent(new Event('resize')));
    await expect(root).not.toHaveAttribute('data-kb', 'open');
    expect((await header.boundingBox())!.y).toBe(y);
    await draft.blur();
  }
  await draft.focus();
  await page.setViewportSize({ width: 390, height: 190 });
  await expect(root).toHaveAttribute('data-kb', 'open');
  await expect(root).toHaveCSS('--kb-h', '190px');
  await page.setViewportSize({ width: 390, height: 380 });
  await expect(root).not.toHaveAttribute('data-kb', 'open');
  await expect(header).toBeVisible();
});
