import { test, expect, type Page, type WebSocketRoute } from '@playwright/test';

// A working agent redraws a few rows many times a second. On the DOM renderer
// (right-to-left setting, phone, screen reader) that used to rebuild every row
// on the screen, and it went on while nobody could see the pane. These check
// that only changed rows are rebuilt, that nothing is while the window is
// hidden, and that what is on the screen is always what is in the buffer.

type Probe = { text: () => string; disposed: boolean };
type Win = { __ottoTermProbe?: Probe[]; __repainted?: Set<Element>; __rebuilds?: number };

async function open(page: Page): Promise<(bytes: string) => void> {
  let live: WebSocketRoute | null = null;
  await page.routeWebSocket(/\/ws\/term\//, (ws) => {
    live = ws;
    ws.onMessage((message) => {
      const frame = JSON.parse(String(message));
      if (frame.type === 'credit') ws.send(JSON.stringify({ type: 'credit', window: frame.window }));
      if (frame.type === 'scrollback') {
        const lines = Array.from({ length: 12 }, (_, i) => `\x1b[${i + 1};1HLINE-${i} \x1b[32mgreen\x1b[0m`).join('');
        ws.send(JSON.stringify({ type: 'scrollback', data: Buffer.from('\x1b[2J' + lines).toString('base64'), epoch: 1 }));
      }
    });
  });
  await page.addInitScript(() => {
    localStorage.setItem('otto_base', location.origin);
    localStorage.setItem('otto_token', 'fixture');
    localStorage.setItem('otto_term_rtl_bidi', '1');
    (window as unknown as Win).__ottoTermProbe = [];
  });
  await page.route('**/api/v1/**', (route) => route.fulfill({ json: [] }));
  await page.goto('/e2e/fixtures/terminal-links.html?keepalive');
  await expect(page.locator('.xterm-rows')).toContainText('LINE-11', { timeout: 20_000 });
  return (bytes) => live!.send(Buffer.from(bytes));
}

const buffer = (page: Page) => page.evaluate(() =>
  (window as unknown as Win).__ottoTermProbe!.filter((p) => !p.disposed).at(-1)!.text().split('\n').slice(0, 12).map((l) => l.trimEnd()));
const drawn = (page: Page) => page.evaluate(() =>
  [...document.querySelectorAll('.xterm-rows > div')].slice(0, 12).map((r) => (r.textContent ?? '').replace(/\u00a0/g, ' ').trimEnd()));

/** Time for a repaint that must NOT happen, and the pace of the output. */
const quiet = (page: Page, ms: number) => page.waitForTimeout(ms); // ui-guards: allow — proves absence

/** Count row rebuilds from here on. */
async function watch(page: Page): Promise<void> {
  await page.evaluate(() => {
    const w = window as unknown as Win;
    w.__repainted = new Set(); w.__rebuilds = 0;
    new MutationObserver((records) => {
      for (const r of records) if ((r.target as Element).parentElement?.classList.contains('xterm-rows') && r.addedNodes.length) { w.__repainted!.add(r.target as Element); w.__rebuilds!++; }
    }).observe(document.querySelector('.xterm-rows')!, { childList: true, subtree: true });
  });
}
const rebuilt = (page: Page) => page.evaluate(() => {
  const rows = [...document.querySelectorAll('.xterm-rows > div')];
  return [...(window as unknown as Win).__repainted!].map((r) => rows.indexOf(r)).sort((a, b) => a - b);
});

test('a spinner rebuilds its own row, and the screen always matches the buffer', async ({ page }) => {
  const send = await open(page);
  await quiet(page, 1500); // the clean-up repaint after the first frame
  await watch(page);
  for (let i = 0; i < 15; i++) {
    send(`\x1b[1;1HLINE-0\x1b[6;1H\x1b[2KWorking ${i}\x1b[12;1H`); // row 1 rewritten as it was: dirty, not changed
    await quiet(page, 100);
  }
  await expect.poll(async () => (await drawn(page))[5]).toBe('Working 14');
  await quiet(page, 1200); // past the forced full repaint
  const rows = await rebuilt(page);
  expect(rows, 'the spinner row was rebuilt').toContain(5);
  expect(rows.every((r) => r === 5 || r === 11), `only the spinner and the cursor row: ${rows}`).toBe(true);
  // Text, colour alone, a combining mark, right-to-left text, and a scroll.
  send('\x1b[3;1H\x1b[2Kשלום otto\x1b[4;1H\x1b[2Ke\u0301 one\x1b[5;1H\x1b[2K\x1b[31mLINE-4 green\x1b[0m');
  await expect.poll(() => drawn(page).then((d) => d[2])).toBe('שלום otto');
  expect(await drawn(page)).toEqual(await buffer(page));
  await expect(page.locator('.xterm-rows > div').nth(2)).toHaveCSS('direction', 'rtl');
  await expect(page.locator('.xterm-rows > div').nth(4).locator('span').first()).toHaveClass(/xterm-fg-1/);
  send('\x1b[4;1H\x1b[2Ke\u0300 one\x1b[3;1H\x1b[2Kplain');
  await expect.poll(() => drawn(page).then((d) => d[3])).toBe('e\u0300 one');
  await expect(page.locator('.xterm-rows > div').nth(2)).toHaveCSS('direction', 'ltr');
  send('\x1b[999;1H\r\n\r\n');
  await expect.poll(async () => JSON.stringify(await drawn(page)) === JSON.stringify(await buffer(page)) && (await drawn(page))[0]).toBe('plain');
});

test('a hidden window draws nothing, and draws the present on return', async ({ page }) => {
  const send = await open(page);
  const visibility = (state: string) => page.evaluate((s) => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => s });
    document.dispatchEvent(new Event('visibilitychange'));
  }, state);
  await quiet(page, 1500);
  await visibility('hidden');
  await quiet(page, 200);
  await watch(page);
  for (let i = 0; i < 10; i++) { send(`\x1b[6;1H\x1b[2KAway ${i}\x1b[999;1H\r\n`); await quiet(page, 100); }
  await quiet(page, 1200);
  expect(await page.evaluate(() => (window as unknown as Win).__rebuilds)).toBe(0);
  await visibility('visible');
  await expect.poll(async () => JSON.stringify(await drawn(page)) === JSON.stringify(await buffer(page))).toBe(true);
  expect(await page.evaluate(() => (window as unknown as Win).__rebuilds)).toBeGreaterThan(0);
});
