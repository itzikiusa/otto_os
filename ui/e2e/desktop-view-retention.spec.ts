import { randomUUID } from 'node:crypto';
import { expect, test, type Page } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';
import { ITEMS, mockThread, TURNS } from './threadsReadingFixture';
import { setupFileThread } from './threadFilesFixture';

test.use({ serviceWorkers: 'block' });
test.setTimeout(120_000);

const measure = !!process.env.OTTO_RETENTION_EVIDENCE;
const cycles = measure ? 8 : 2;

async function samples(page: Page) {
  const cdp = measure && page.context().browser()?.browserType().name() === 'chromium'
    ? await page.context().newCDPSession(page) : null;
  return async (view: string, cycle: number) => {
    if (!measure) return;
    await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    await cdp?.send('HeapProfiler.collectGarbage');
    const { usedSize, backingStorageSize } = await cdp?.send('Runtime.getHeapUsage') ?? {};
    const dom = await page.evaluate(() => ({
      elements: document.querySelectorAll('*').length, editors: document.querySelectorAll('.cm-editor').length,
      terminals: document.querySelectorAll('.xterm').length, frames: document.querySelectorAll('iframe').length,
    }));
    console.log(JSON.stringify({ view, cycle, usedSize, backingStorageSize, ...dom, ...await cdp?.send('Memory.getDOMCounters') }));
  };
}

/** Every persistent shell page stays mounted when switching across sidebar
 *  modules (shell/keepAlive). Visiting 14+ other pages must keep Agents and
 *  the IDE mounted without resetting them. */
const OTHER_PAGES = ['home', 'threads', 'workflows', 'scheduled-tasks', 'git', 'ci', 'vault', 'connections', 'api', 'usage', 'kubernetes', 'containers', 'browser', 'settings'];
async function visitOtherPages(page: Page) {
  for (const name of OTHER_PAGES) {
    await page.goto('/#/' + name);
    await expect(page.locator(`[data-page-slot="${name}"]:not(.inactive)`)).toBeVisible();
  }
  for (const name of ['agents', 'ide', 'browser', 'settings']) {
    await expect(page.locator(`[data-page-slot="${name}"]`)).toHaveCount(1);
  }
}

type TerminalProbe = { disposed: boolean; text(): string };
async function terminalText(page: Page) {
  return page.evaluate(() => {
    const win = window as Window & { __ottoTermProbe?: TerminalProbe[] };
    // Disposed probes close over their engine and must not skew measurements.
    win.__ottoTermProbe = (win.__ottoTermProbe ?? []).filter(p => !p.disposed);
    return win.__ottoTermProbe.at(-1)?.text() ?? '';
  });
}

test('editor draft and the running shell both survive view eviction', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Editor and console');
  const root = tempDir('otto-retention-');
  const file = join(root, 'notes.txt');
  writeFileSync(file, 'Local example');
  const response = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/sessions', {
    data: { kind: 'agent', provider: 'shell', title: 'Sample shell', cwd: root, meta: { origin: 'e2e' } },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  const id = (await response.json()).id;
  await ctx.dispose();
  await taskTheme(page);
  await page.addInitScript(w => {
    Object.assign(window, { __ottoTermProbe: [] });
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto.ide.preferences.v1', JSON.stringify({ autoSave: false }));
  }, workspace);
  const sample = await samples(page);
  const editor = page.locator('.ide-editor-area .cm-content:visible').first();
  const dirty = page.getByTestId('ide-tabs-strip').locator('.ide-tab.active .ide-dirty-dot');
  const terminal = page.locator('[data-session="' + id + '"] .xterm').first();
  let attaches = 0, beforeReset = 0;
  page.on('websocket', s => { if (s.url().includes('/ws/term/' + id)) attaches++; });
  await page.goto('/#/ide?' + new URLSearchParams({ root, file }));
  await expect(editor).toContainText('Local example', { timeout: 25_000 });
  await editor.click();
  await page.keyboard.press('ControlOrMeta+End');
  await page.keyboard.type(' Local draft');
  await expect(dirty).toBeVisible();
  for (let cycle = 0; cycle < cycles; cycle++) {
    await page.goto('/#/agents/' + id);
    await expect(terminal).toBeVisible({ timeout: 20_000 });
    await expect(editor).toHaveCount(0);
    await expect.poll(() => terminalText(page)).toMatch(/\S/);
    await terminal.click();
    // This value lives only in the original PTY. The complete expected
    // output never appears in the command line itself.
    if (cycle === 0) {
      await page.keyboard.type("printf '\\033[2J\\033[H'; OTTO_EXAMPLE=present; while read -r n; do echo check-$n-$OTTO_EXAMPLE; done");
      await page.keyboard.press('Enter');
    }
    await page.keyboard.type(String(cycle));
    await page.keyboard.press('Enter');
    await expect.poll(() => terminalText(page)).toContain('check-' + cycle + '-present');
    await sample('shell', cycle);
    if (cycle === cycles - 1) await taskEvidence(page, 'shell');
    await page.goto('/#/ide');
    await expect(editor).toContainText('Local draft', { timeout: 15_000 });
    await expect(dirty).toBeVisible();
    // Agents stays mounted, hidden, while the IDE shows (shell/keepAlive).
    await expect(terminal).toBeHidden();
    await terminalText(page);
    await sample('editor', cycle);
    if (cycle === cycles - 2) {
      await visitOtherPages(page);
      // Agents and IDE remain persistently mounted across all sidebar switches.
      await expect(terminal).toBeHidden();
      // Simulate the application's invalidation signal without changing the
      // daemon identity: the parked terminal goes too, so a fresh socket must
      // attach to the same shell.
      beforeReset = attaches;
      await page.evaluate(() => window.dispatchEvent(new Event('otto:auth-changed')));
    }
  }
  expect(attaches).toBeGreaterThan(beforeReset);
  expect(readFileSync(file, 'utf8')).toBe('Local example');
  await taskEvidence(page, 'editor');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+z');
  await expect(editor).not.toContainText('Local draft');
  await page.keyboard.press('ControlOrMeta+Shift+z');
  await expect(editor).toContainText('Local draft');
  await expect(dirty).toBeVisible();
});

test('leaving the inspector source reader releases its editor and keeps scroll and draft', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Thread and files');
  await ctx.dispose();
  await page.setViewportSize({ width: 1580, height: 900 });
  await page.addInitScript(() => localStorage.setItem('otto_threads_chrome_v1', JSON.stringify({ surfaces: ['files', 'changes'] })));
  const sample = await samples(page);
  await setupFileThread(page, workspace, process.env.OTTO_TASK_THEME === 'dark');
  const draft = page.getByTestId('runtime-composer');
  const files = page.getByTestId('inspector-files-tab');
  const reader = files.locator('.cm-scroller');
  const toggle = page.getByTestId('open-side-panel');
  await draft.fill('Review the file positions');
  await page.locator('a.file-ref', { hasText: 'results/out.html' }).last().press('Enter');
  await expect(files.getByTestId('file-preview-html-frame')).toBeVisible();
  await files.getByRole('button', { name: 'Source' }).click();
  await expect(reader).toBeVisible();
  // First layout can still size and scroll the editor. Set the test
  // position once layout accepts it. Returns below are strictly read-only.
  await expect.poll(() => reader.evaluate(async el => {
    el.scrollTop = 2200;
    await new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done())));
    return el.scrollTop;
  })).toBeCloseTo(2200, 0);
  for (let cycle = 0; cycle < cycles; cycle++) {
    await expect.poll(() => reader.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
    await sample('source', cycle);
    await page.getByTestId('threads-tab-changes').press('Enter');
    await expect(page.getByTestId('threads-tab-changes')).toHaveAttribute('aria-selected', 'true');
    await sample('other', cycle);
    await expect(reader).toHaveCount(0);
    await page.getByTestId('threads-tab-files').press('Enter');
    await expect.poll(() => reader.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
    await toggle.press('Enter');
    await expect(files).toHaveCount(0);
    await sample('thread', cycle);
    await toggle.press('Enter');
    await expect(draft).toHaveValue('Review the file positions');
  }
  await expect.poll(() => reader.evaluate(el => el.scrollTop)).toBeCloseTo(2200, 0);
  await taskEvidence(page, 'reader');
});

test('the previous workspace reader is absent while its namesake is still loading', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const first = await seedWorkspace(ctx, base, 'Original notes');
  const second = await seedWorkspace(ctx, base, 'Later notes');
  await ctx.dispose();
  await page.setViewportSize({ width: 1580, height: 900 });
  await setupFileThread(page, first, process.env.OTTO_TASK_THEME === 'dark');
  const files = page.getByTestId('inspector-files-tab');
  const link = page.locator('a.file-ref', { hasText: 'results/notes.md' }).last();
  await link.press('Enter');
  await expect(files.getByRole('heading', { name: 'Design notes' })).toBeVisible();
  await mockThread(page, second, 'new-notes', [ITEMS[0], { ...ITEMS.at(-1), text: 'Check `results/notes.md`.' }], TURNS);
  let release!: () => void;
  const waiting = new Promise<void>(done => { release = done; });
  await page.route('**/api/v1/fs/read?*', async route => {
    await waiting;
    await route.fulfill({ json: {
      path: '/tmp/harbor/results/notes.md', language: 'markdown', truncated: false, content: '# Later notes',
    } });
  });
  await page.evaluate(() => {
    const win = window as Window & { mixed?: boolean };
    const observe = new MutationObserver(() => {
      if (document.querySelector('[data-testid="runtime-thread-new-notes"]') &&
        document.querySelector('[data-testid="inspector-files-tab"]')?.textContent?.includes('Design notes')) win.mixed = true;
    });
    observe.observe(document.body, { subtree: true, childList: true, characterData: true });
  });
  try {
    await page.goto('/#/threads/new-notes');
    await expect(page.getByTestId('runtime-thread-new-notes')).toBeVisible();
    const pending = page.waitForRequest('**/api/v1/fs/read?*');
    await link.press('Enter');
    await pending;
    await expect(files).not.toContainText('Design notes');
  } finally {
    release();
  }
  await expect(files.getByRole('heading', { name: 'Later notes' })).toBeVisible();
  expect(await page.evaluate(() => (window as Window & { mixed?: boolean }).mixed)).toBeFalsy();
  await taskEvidence(page, 'namesake');
});

test('signing out and in as a second user never paints the previous thread or draft', async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 1280, height: 800 });
  const { ctx, base } = await apiCtx();
  async function actor(label: string) {
    const username = 'retention-' + randomUUID().slice(0, 8);
    const password = randomUUID();
    const user = await ctx.post(base + '/api/v1/users', { data: { username, password, display_name: label } });
    expect(user.ok()).toBeTruthy();
    const id = (await user.json()).id as string;
    const grant = await ctx.put(base + '/api/v1/users/' + id + '/grants', { data: {
      grants: [{ feature: 'agents', capability: 'edit' }],
    } });
    expect(grant.ok()).toBeTruthy();
    const workspace = await seedWorkspace(ctx, base, label);
    const access = await ctx.put(base + '/api/v1/workspaces/' + workspace + '/members', { data: {
      members: [{ user_id: id, role: 'editor' }],
    } });
    expect(access.ok()).toBeTruthy();
    return { username, password, label };
  }
  const [one, two] = await Promise.all([actor('Summer work'), actor('Winter work')]).finally(() => ctx.dispose());
  const signIn = async (account: typeof one) => {
    await page.getByLabel('Username').fill(account.username);
    await page.getByLabel('Password', { exact: true }).fill(account.password);
    await page.getByRole('button', { name: 'Sign In', exact: true }).click();
    await expect(page.getByTestId('remote-workspace')).toContainText(account.label);
  };
  // Sign in from the empty fixture browser without signing out the test daemon's
  // shared administrator. The focused Threads view exposes the sign-out action.
  await page.addInitScript(() => {
    if (sessionStorage.getItem('view-retention-start')) return;
    localStorage.removeItem('otto_token');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    sessionStorage.setItem('view-retention-start', '1');
  });
  await page.goto('/?ottoPane=threads#/threads');
  await signIn(one);
  const create = page.getByTestId('threads-new-btn');
  await create.click();
  const stage = page.getByTestId('new-thread-stage');
  await stage.getByTestId('picker-agent').click();
  await page.getByTestId('model-picker-provider-codex').click();
  await page.keyboard.press('Escape');
  await stage.getByTestId('new-thread-input').fill('Summer summary');
  await stage.getByTestId('new-thread-send-btn').click();
  await expect(page.getByText('echo: Summer summary', { exact: true })).toBeVisible();
  const composer = page.getByTestId('runtime-composer');
  await composer.fill('Summer draft');
  await page.getByRole('button', { name: 'Sign out', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Sign In', exact: true })).toBeVisible();
  const observed = await page.evaluateHandle(() => {
    const result = { flashed: false };
    const check = () => {
      if (document.body.textContent?.includes('Summer ') ||
        Array.from(document.querySelectorAll('textarea')).some(t => t.value.includes('Summer '))) result.flashed = true;
    };
    const observer = new MutationObserver(check);
    observer.observe(document.body, { subtree: true, characterData: true, childList: true });
    return { result, stop: () => observer.disconnect() };
  });
  await signIn(two);
  await create.click();
  await expect(stage.getByTestId('new-thread-input')).toHaveValue('');
  await stage.getByTestId('new-thread-input').fill('Winter draft');
  await expect(page.getByTestId('threads-sidebar')).not.toContainText('Summer');
  await expect(composer).toHaveCount(0);
  await taskEvidence(page, 'second-user');
  expect(await observed.evaluate(o => { o.stop(); return o.result.flashed; })).toBe(false);
});

test('browser remote HTML file preview and other pages preserve state across sidebar switches', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Persistent browser');
  const root = tempDir('otto-browser-persist-');
  const htmlFile = join(root, 'report.html');
  writeFileSync(
    htmlFile,
    '<!doctype html><html><body><h1>Persistent HTML Report</h1><input id="note" value="initial" /></body></html>',
  );
  await ctx.dispose();
  await taskTheme(page);
  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);

  await page.goto('/#/browser');
  await expect(page.locator('[data-page-slot="browser"]:not(.inactive)')).toBeVisible({ timeout: 20_000 });
  const address = page.getByLabel(/address|url/i).first();
  await address.fill(htmlFile);
  await address.press('Enter');

  const frameEl = page.getByTestId('local-page');
  await expect(frameEl).toBeVisible({ timeout: 20_000 });
  const frame = page.frameLocator('[data-testid="local-page"]');
  await expect(frame.getByRole('heading', { name: 'Persistent HTML Report' })).toBeVisible({ timeout: 15_000 });
  await frame.locator('#note').fill('kept across module switches');

  // Switch away to Agents, then Settings, then AWS, then back to Browser.
  await page.goto('/#/agents');
  await expect(page.locator('[data-page-slot="agents"]:not(.inactive)')).toBeVisible();
  await expect(page.locator('[data-page-slot="browser"].inactive')).toHaveCount(1);

  await page.goto('/#/settings/logs');
  await expect(page.locator('[data-page-slot="settings"]:not(.inactive)')).toBeVisible();

  await page.goto('/#/aws');
  await expect(page.locator('[data-page-slot="aws"]:not(.inactive)')).toBeVisible();

  await page.goto('/#/browser');
  await expect(page.locator('[data-page-slot="browser"]:not(.inactive)')).toBeVisible();
  // Exact same iframe and typed input state preserved without reload or reset.
  await expect(frameEl).toBeVisible();
  await expect(frame.locator('#note')).toHaveValue('kept across module switches');
});

test('browser remote HTML file preserves scroll position across live file refreshes', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Persistent browser scroll');
  const root = tempDir('otto-browser-scroll-');
  const htmlFile = join(root, 'live-report.html');
  const makeHtml = (heading: string) =>
    `<!doctype html><html><body style="margin:0"><h1 id="h">${heading}</h1><div style="height:4000px;background:linear-gradient(#eee,#ccc)"></div><p id="end">Bottom</p></body></html>`;
  writeFileSync(htmlFile, makeHtml('Version 1'));
  await ctx.dispose();
  await taskTheme(page);
  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);

  await page.goto('/#/browser');
  await expect(page.locator('[data-page-slot="browser"]:not(.inactive)')).toBeVisible({ timeout: 20_000 });
  const address = page.getByLabel(/address|url/i).first();
  await address.fill(htmlFile);
  await address.press('Enter');

  const frame = page.frameLocator('[data-testid="local-page"]');
  await expect(frame.locator('#h')).toHaveText('Version 1', { timeout: 15_000 });
  // Scroll deep into the remote HTML page.
  await frame.locator('#h').evaluate(() => window.scrollTo(0, 1400));
  await expect.poll(() => frame.locator('#h').evaluate(() => window.scrollY)).toBeGreaterThanOrEqual(1300);
  // Wait two animation frames so the iframe's rAF-throttled scroll sync posts its snapshot.
  await frame.locator('#h').evaluate(
    () => new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r()))),
  );

  // Overwrite the HTML file on disk: LocalPage's 3s poll detects the new version
  // and swaps in the refreshed frame WITHOUT jumping scroll back to 0.
  writeFileSync(htmlFile, makeHtml('Version 2'));
  await expect(frame.locator('#h')).toHaveText('Version 2', { timeout: 15_000 });
  await expect.poll(() => frame.locator('#h').evaluate(() => window.scrollY)).toBeGreaterThanOrEqual(1300);
});
