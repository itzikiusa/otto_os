import { test, expect, webkit, devices, type APIRequestContext, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

// Grid feed (docs/contracts/ws.md "Grid feed"): when ANOTHER viewer (a remote
// browser, a phone tab) takes the session's PTY size, the open pane must say
// so and take it back on request, and take it back by itself once that viewer
// leaves. Before the feed, the pane kept painting the other grid's output
// (stale bottom rows, broken TUI frames) until the session was restarted.
//
// Raw /ws/term probes cover protocol edge cases. The paired test below
// also drives two independent renderers against the same disposable shell.
// Desktop-browser project only.

let ctx: APIRequestContext;
let base: string;
let token: string;

interface Sock {
  grids: Array<{ cols: number; rows: number; owner: string }>;
  send: (frame: unknown) => void;
  close: () => void;
}

async function attach(id: string): Promise<Sock> {
  const ws = new WebSocket(`${base.replace('http', 'ws')}/ws/term/${id}?view=1`, ['otto-bearer', token]);
  const grids: Sock['grids'] = [];
  ws.onmessage = (ev) => {
    if (typeof ev.data !== 'string') return;
    const f = JSON.parse(ev.data) as { type?: string; cols?: number; rows?: number; owner?: string };
    if (f.type === 'grid') grids.push({ cols: f.cols ?? 0, rows: f.rows ?? 0, owner: f.owner ?? '' });
  };
  await new Promise<void>((resolve, reject) => {
    ws.onopen = () => resolve();
    ws.onerror = () => reject(new Error('ws error'));
  });
  return { grids, send: (f) => ws.send(JSON.stringify(f)), close: () => ws.close() };
}

const last = (s: Sock) => s.grids[s.grids.length - 1];

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const c = await apiCtx();
  ctx = c.ctx;
  base = c.base;
  token = c.token;
});

test.afterEach(async () => {
  await ctx?.dispose();
});

test('another window sizing the PTY: the pane offers a take-over and reclaims it when that window leaves', async ({ page }) => {
  const wsId = await seedWorkspace(ctx, base);
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'GridTakeover', cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  const id = ((await r.json()) as { id: string }).id;

  // The pane only opens a session of the ACTIVE workspace.
  await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), wsId);
  await page.goto(`/#/agents/${id}`);
  const host = page.locator('.term-host');
  await expect(host).toBeVisible({ timeout: 30_000 });
  const cols = () => host.getAttribute('data-cols').then((v) => Number(v ?? '0'));
  await expect.poll(cols, { timeout: 15_000 }).toBeGreaterThan(80);
  const paneCols = await cols();

  // The other window: attaches (told the current grid), claims + resizes small.
  const remote = await attach(id);
  await expect.poll(() => remote.grids.length, { timeout: 10_000 }).toBeGreaterThan(0);
  remote.send({ type: 'claim', cols: 60, rows: 15 });
  await expect.poll(() => last(remote), { timeout: 10_000 }).toEqual({ cols: 60, rows: 15, owner: 'self' });

  const chip = page.locator('.term-overlay[data-foreign-grid="60x15"]');
  await expect(chip).toBeVisible({ timeout: 10_000 });
  await expect(chip).toContainText('Live · Local size');

  // One click takes the grid back at the pane's own size.
  await chip.getByRole('button', { name: 'Use this pane' }).click();
  await expect(chip).toBeHidden({ timeout: 10_000 });
  await expect.poll(() => last(remote), { timeout: 10_000 }).toMatchObject({ cols: paneCols, owner: 'other' });

  // The other window takes it again, then closes: the visible pane takes the
  // grid back by itself (authority is sticky server-side; only a claim moves it).
  remote.send({ type: 'claim', cols: 70, rows: 18 });
  await expect(page.locator('.term-overlay[data-foreign-grid="70x18"]')).toBeVisible({ timeout: 10_000 });
  remote.close();
  await expect(page.locator('.term-overlay[data-foreign-grid]')).toHaveCount(0, { timeout: 10_000 });
  const probe = await attach(id);
  await expect.poll(() => last(probe), { timeout: 10_000 }).toMatchObject({ cols: paneCols, owner: 'other' });
  probe.close();
});

test('a viewer that merely (re)connects never takes the size from the pane in use', async ({ page }) => {
  // 2026-11-09: a second device's Otto tab re-attached every few seconds; each
  // attach sent a bare claim and re-pinned the working pane's PTY to its own
  // grid, garbling the TUI. A bare (attach) claim must not move authority away
  // from another ATTACHED viewer; only a claim WITH a grid (focus, typing,
  // "Use this pane") does.
  const wsId = await seedWorkspace(ctx, base);
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'GridReattach', cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  const id = ((await r.json()) as { id: string }).id;
  await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), wsId);
  await page.goto(`/#/agents/${id}`);
  const host = page.locator('.term-host');
  await expect(host).toBeVisible({ timeout: 30_000 });
  const cols = () => host.getAttribute('data-cols').then((v) => Number(v ?? '0'));
  await expect.poll(cols, { timeout: 15_000 }).toBeGreaterThan(80);
  const paneCols = await cols();

  // Three reconnects of "another device": attach, bare claim, its own resize.
  for (let i = 0; i < 3; i++) {
    const remote = await attach(id);
    await expect.poll(() => remote.grids.length, { timeout: 10_000 }).toBeGreaterThan(0);
    remote.send({ type: 'claim' });
    remote.send({ type: 'resize', cols: 60, rows: 15 });
    await page.waitForTimeout(500); // ui-guards: allow — absence: the bare claim must NOT move the size
    expect(last(remote)).toMatchObject({ cols: paneCols, owner: 'other' });
    remote.close();
  }
  await expect(page.locator('.term-overlay[data-foreign-grid]')).toHaveCount(0);
  await expect.poll(cols).toBe(paneCols);
});

type PairedWindow = Window & { __ottoTermProbe: Array<{
  disposed: boolean;
  text(): string;
  history(): string;
  grid(): { cols: number; rows: number; x: number; y: number };
  selected(): string;
  selectLine(text: string): void;
}> };

async function screen(page: Page) {
  return page.evaluate(() => {
    const t = (window as unknown as PairedWindow).__ottoTermProbe.find((p) => !p.disposed)!;
    return { text: t.text(), history: t.history(), grid: t.grid(), selected: t.selected() };
  });
}

test('desktop and phone keep the same screen, history and cursor while keyboard control moves', async ({ page, baseURL }, info) => {
  test.setTimeout(90_000);
  const wsId = await seedWorkspace(ctx, base);
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Two screens', cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  const { id } = await r.json() as { id: string };
  const browser = await webkit.launch();
  try {
    const phone = await browser.newPage({ ...devices['iPhone 13'], baseURL, storageState: info.project.use.storageState });
    const sizes: number[] = [];
    phone.on('websocket', (socket) => {
      if (!socket.url().includes('/ws/term/')) return;
      socket.on('framesent', ({ payload }) => {
        if (typeof payload !== 'string') return;
        const f = JSON.parse(payload);
        if (f.type === 'resize') sizes.push(f.rows);
      });
    });
    const open = async (p: Page) => {
      await p.addInitScript((w) => {
        localStorage.setItem('otto_workspace', w);
        (window as unknown as PairedWindow).__ottoTermProbe = [];
      }, wsId);
      await p.goto('/#/agents/' + id);
      await expect(p.locator('.term-host')).toBeVisible();
      await expect.poll(async () => (await screen(p)).text.trim()).not.toBe('');
    };
    const type = async (p: Page, command: string) => {
      await p.keyboard.type(command);
      await p.keyboard.press('Enter');
    };
    const sameGrid = async () => {
      const grid = (await screen(page)).grid;
      await expect.poll(async () => (await screen(phone)).grid).toEqual(grid);
    };
    await open(page);
    await page.locator('.term-host').click();
    await type(page, "printf 'FULL\\n'; stty size");
    const wide = (await screen(page)).grid;
    await expect.poll(async () => (await screen(page)).text).toContain(`FULL\n${wide.rows} ${wide.cols}`);
    await open(phone);
    const remote = phone.locator('[data-foreign-grid]');
    await expect(remote).toHaveAttribute('data-foreign-grid', `${wide.cols}x${wide.rows}`);
    await sameGrid();
    await expect.poll(async () => phone.evaluate(() => {
      const strip = document.querySelector('[data-foreign-grid]')!.getBoundingClientRect();
      const canvas = document.querySelector('.term-host .xterm-screen')!.getBoundingClientRect();
      return strip.bottom <= canvas.top && canvas.right <= innerWidth;
    })).toBe(true);
    // Reading and writing a private draft leave the sender and grid untouched.
    await phone.getByRole('button', { name: 'Read transcript' }).tap();
    await expect(phone.getByRole('region', { name: 'Terminal output' })).toContainText('FULL');
    await phone.getByText('Switch to terminal').tap();
    await phone.getByRole('button', { name: 'Draft', exact: true }).tap();
    const draft = phone.getByRole('textbox', { name: 'Terminal draft' });
    await draft.fill("printf 'PHONE\\n'; stty size");
    const portrait = phone.viewportSize()!;
    await phone.setViewportSize({ width: portrait.height, height: portrait.width });
    await expect(draft).toHaveValue("printf 'PHONE\\n'; stty size");
    await phone.setViewportSize(portrait);
    await phone.evaluate(() => { window.dispatchEvent(new Event('focus')); document.dispatchEvent(new Event('visibilitychange')); });
    await expect(draft).toHaveValue("printf 'PHONE\\n'; stty size");
    expect((await screen(page)).history).not.toContain('PHONE');
    expect((await screen(page)).grid).toMatchObject({ cols: wide.cols, rows: wide.rows });
    await phone.getByText('Take over and send').tap();
    await expect(page.locator('[data-foreign-grid]')).toBeVisible();
    await expect(remote).toHaveCount(0);
    const small = (await screen(phone)).grid;
    expect(small.cols).toBeLessThan(wide.cols);
    for (const p of [page, phone]) {
      await expect.poll(async () => (await screen(p)).text).toContain(`PHONE\n${small.rows} ${small.cols}`);
    }
    // Mobile WebKit does not provide a native keyboard in headless runs.
    // Animate its usable space and verify the PTY sees only the settled grid.
    await phone.locator('.term-host').tap();
    await phone.keyboard.type("echo keyboard-draft-0123456789012345678901234567890");
    const start = sizes.length;
    for (let cycle = 0; cycle < 5; cycle++) {
      for (const opening of [true, false]) {
        await phone.evaluate(async (show) => {
          const host = document.querySelector<HTMLElement>('.term-host')!;
          for (let i = 1; i <= 5; i++) {
            host.style.bottom = (4 + (show ? i : 5 - i) * 22) + 'px';
            await new Promise<void>((done) => requestAnimationFrame(() => done()));
          }
        }, opening);
        await expect.poll(async () => (await screen(phone)).grid.rows < small.rows).toBe(opening);
      }
    }
    expect(sizes.slice(start)).toHaveLength(10);
    await phone.keyboard.press('Enter');
    await expect.poll(async () => (await screen(phone)).history).toContain('keyboard-draft-0123456789012345678901234567890');
    await page.evaluate(() => { window.dispatchEvent(new Event('focus')); document.dispatchEvent(new Event('visibilitychange')); });
    await expect(page.locator('[data-foreign-grid]')).toBeVisible();
    // No click or refocus on the desktop. A user key is the takeover.
    await type(page, "printf 'DESKTOP\\n'; stty size");
    await expect(remote).toHaveAttribute('data-foreign-grid', `${wide.cols}x${wide.rows}`);
    for (const p of [page, phone]) {
      await expect.poll(async () => (await screen(p)).text).toContain(`DESKTOP\n${wide.rows} ${wide.cols}`);
    }
    await type(page, "i=0; while [ \"$i\" -lt 90 ]; do i=$((i+1)); printf 'line-%03d\\n' \"$i\"; done");
    for (const p of [page, phone]) {
      await expect.poll(async () => (await screen(p)).text).toContain('line-090');
      const rows = (await screen(p)).history.split('\n').filter((line) => /^line-\d{3}$/.test(line));
      expect(rows).toEqual(Array.from({ length: 90 }, (_, i) => 'line-' + String(i + 1).padStart(3, '0')));
    }
    await sameGrid();
    await phone.reload();
    await expect(remote).toBeVisible();
    await expect.poll(async () => (await screen(phone)).history).toContain('line-089\nline-090');
    // Check a passive reader's actual selection through automatic handoff.
    await phone.evaluate(() => {
      const t = (window as unknown as PairedWindow).__ottoTermProbe.find((p) => !p.disposed)!;
      t.selectLine('line-020');
    });
    await expect.poll(async () => (await screen(phone)).selected).toBe('line-020');
    await page.close();
    await expect(remote).toHaveCount(0);
    await expect.poll(async () => (await screen(phone)).grid.cols).toBe(small.cols);
    await expect.poll(async () => (await screen(phone)).selected).toBe('line-020');
    await expect.poll(async () => (await screen(phone)).text.split('\n')[0]).toBe('line-020');
    // Our plain fixture shell has no integration. Emit the same OSC 133
    // boundaries an integrated shell would send around a long build log.
    const previous = phone.getByRole('button', { name: 'Previous command' });
    await expect(previous).toHaveCount(0);
    await phone.locator('.term-host').tap();
    await type(phone, "printf '\\033]133;A\\007build-start\\n'; i=0; while [ \"$i\" -lt 500 ]; do i=$((i+1)); echo row-$i; done; printf '\\033]133;D;0\\007build-succeeded\\n'");
    await expect.poll(async () => (await screen(phone)).text).toContain('row-500\nbuild-succeeded');
    await previous.tap();
    await expect.poll(async () => (await screen(phone)).text).toContain('build-start\nrow-1');
    await phone.getByRole('button', { name: 'Next result' }).tap();
    await expect.poll(async () => (await screen(phone)).text).toContain('row-500\nbuild-succeeded');
  } finally {
    await browser.close();
  }
});

test('two desktops render one shell at their own font and pane width, including after handoff', async ({ page, browser, baseURL }, info) => {
  const ws = await seedWorkspace(ctx, base);
  const r = await ctx.post(`${base}/api/v1/workspaces/${ws}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Two desktops', cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  expect(r.ok()).toBeTruthy();
  const { id } = await r.json() as { id: string };
  const office = await browser.newPage({ baseURL, storageState: info.project.use.storageState, deviceScaleFactor: 2 });
  const open = async (p: Page, font: number, width: number, height: number) => {
    await p.setViewportSize({ width, height });
    await p.addInitScript(({ ws, font }) => {
      localStorage.setItem('otto_workspace', ws);
      localStorage.setItem('otto_term_font', String(font));
      localStorage.setItem('otto_right_open', '0');
      localStorage.setItem('otto_term_rtl_bidi', '0');
      (window as unknown as PairedWindow).__ottoTermProbe = [];
    }, { ws, font });
    await p.goto('/#/agents/' + id);
    await expect(p.locator('.term-host')).toBeVisible();
    await expect.poll(async () => (await screen(p)).text.trim()).not.toBe('');
  };
  const live = (p: Page) => p.getByRole('region', { name: 'Live terminal output' });
  try {
    await open(page, 13, 2220, 1190);
    await page.locator('.term-host').click();
    await page.keyboard.type("printf 'FROM_HOME\\n'; stty size");
    await page.keyboard.press('Enter');
    const { cols, rows } = (await screen(page)).grid;
    const home = { cols, rows };
    await expect.poll(async () => (await screen(page)).text).toContain(`FROM_HOME\n${home.rows} ${home.cols}`);
    await open(office, 17, 1360, 800);
    await expect(live(office)).toContainText('FROM_HOME');
    await expect(live(office)).toHaveCSS('font-size', '17px');
    await expect(live(office)).toHaveCSS('transform', 'none');
    await page.keyboard.type("printf '%0180d\\n' 42; echo STILL_LIVE");
    await page.keyboard.press('Enter');
    await expect(live(office)).toContainText('0'.repeat(178) + '42');
    const width = () => live(office).evaluate(el => el.clientWidth);
    const first = await width();
    await office.setViewportSize({ width: 1150, height: 710 });
    await expect.poll(width).toBeLessThan(first);
    expect(await live(office).evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
    expect((await screen(page)).grid).toMatchObject(home);
    await office.getByRole('button', { name: 'Exact grid' }).click();
    await expect(live(office)).toBeHidden();
    await expect(office.locator('[data-foreign-grid]')).toContainText(`${cols}×${rows}`);
    await office.getByRole('button', { name: 'Exact grid' }).click();
    await live(office).click();
    await office.keyboard.type('echo OFFICE_ACTIVE');
    await office.keyboard.press('Enter');
    await expect(live(page)).toContainText('OFFICE_ACTIVE');
    await expect(live(page)).toHaveCSS('font-size', '13px');
    await expect(live(office)).toBeHidden();
    expect((await screen(office)).grid.cols).toBeLessThan(home.cols);
    await page.getByRole('button', { name: 'Use this pane' }).click();
    await expect.poll(async () => (await screen(page)).grid).toMatchObject(home);
    await expect(live(office)).toHaveCSS('font-size', '17px');
  } finally {
    await office.close();
  }
});
