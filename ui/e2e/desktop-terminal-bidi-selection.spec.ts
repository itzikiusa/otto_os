import { test, expect, type Page } from '@playwright/test';

// Settings → Appearance → "Right-to-left text in the terminal": the browser
// lays a Hebrew row out right to left, while xterm places the mouse, the
// selection and the links by column. They have to agree (termBidi.ts).
const LINES = [
  'Plain | English | row',
  '  \x1b[3m▎ אין לנו את המפתח הזה. הורדנו את הדרישה: \x1b[34mpnpm test\x1b[39m רץ עכשיו.\x1b[0m',
  '  \x1b[3m▎ זה כבר ב-\x1b[34mdevelop\x1b[39m.\x1b[0m',
  '  \x1b[3m▎ אם משהו נכשל, שלח לי את הלוג.\x1b[0m',
  '  \x1b[3m▎ שורה עם רווחים בסוף' + ' '.repeat(24) + '\x1b[0m',
  '  \x1b[3m▎ פתח את \x1b[34msrc/view.ts\x1b[39m עכשיו\x1b[0m',
  'Done | in | English',
];

async function open(page: Page) {
  await page.addInitScript(() => {
    localStorage.setItem('otto_base', location.origin);
    localStorage.setItem('otto_token', 'fixture');
    localStorage.setItem('otto_term_rtl_bidi', '1');
    localStorage.setItem('otto_term_copy_on_select', '0');
  });
  await page.route('**/api/v1/**', async route => {
    const url = new URL(route.request().url()), path = url.searchParams.get('path') ?? '';
    if (url.pathname.endsWith('/fs/resolve')) {
      const { candidates } = route.request().postDataJSON() as { candidates: string[] };
      return route.fulfill({ json: { results: candidates.map(c => c === 'src/view.ts'
        ? { candidate: c, exists: true, path: '/work/a/src/view.ts', is_dir: false }
        : { candidate: c, exists: false, is_dir: false }) } });
    }
    if (url.pathname.endsWith('/fs/read')) return route.fulfill({ json: { path, content: 'CONTENT', language: 'typescript', truncated: false } });
    if (url.pathname.endsWith('/fs/browse')) return route.fulfill({ json: { path, parent: '/', is_git_repo: false, entries: [] } });
    return route.fulfill({ json: [] });
  });
  await page.routeWebSocket(/\/ws\/term\//, socket => {
    socket.onMessage(message => {
      if (JSON.parse(String(message)).type === 'scrollback') socket.send(JSON.stringify({ type: 'scrollback', data: Buffer.from(LINES.join('\r\n') + '\r\n').toString('base64') }));
    });
  });
  await page.goto('/e2e/fixtures/path-links.html');
  await expect(page.locator('.xterm-rows')).toContainText('Done | in | English');
}

/** The box of the characters of needle in the row that holds it. */
async function box(page: Page, needle: string) {
  let found = { left: 0, right: 0, top: 0, bottom: 0 };
  await expect.poll(async () => {
    const r = await page.locator('.xterm-rows').evaluate((rows, text) => {
      for (const row of rows.children) {
        const at = (row.textContent ?? '').indexOf(text);
        if (at < 0) continue;
        const walker = document.createTreeWalker(row, NodeFilter.SHOW_TEXT), range = document.createRange();
        let node, pos = 0, started = false;
        while ((node = walker.nextNode())) {
          const len = node.textContent!.length;
          if (!started && at < pos + len) { range.setStart(node, at - pos); started = true; }
          if (started && at + text.length <= pos + len) { range.setEnd(node, at + text.length - pos); break; }
          pos += len;
        }
        const b = range.getBoundingClientRect();
        return { left: b.left, right: b.right, top: b.top, bottom: b.bottom };
      }
      return null;
    }, needle);
    if (r) found = r;
    return !!r && r.right > r.left;
  }).toBe(true);
  return found;
}

async function drag(page: Page, from: { x: number; y: number }, to: { x: number; y: number }) {
  await page.mouse.move(from.x, from.y);
  await page.mouse.down();
  await page.mouse.move((from.x + to.x) / 2, (from.y + to.y) / 2, { steps: 4 });
  await page.mouse.move(to.x, to.y, { steps: 4 });
  await page.mouse.up();
}
const mid = (b: { top: number; bottom: number }) => (b.top + b.bottom) / 2;
/** What a copy takes: the terminal mirrors its selection to its textarea. */
const selected = (page: Page) => page.locator('.xterm-helper-textarea').inputValue();
const painted = (page: Page) => page.locator('.xterm-selection > div').evaluateAll(els => els.map(e => e.getBoundingClientRect()).filter(r => r.width > 0 && r.height > 0).map(r => ({ left: r.left, right: r.right, top: r.top, bottom: r.bottom })));

test('dragging over Hebrew selects and highlights the words under the pointer', async ({ page }, info) => {
  await open(page);
  const word = await box(page, 'המפתח');
  await drag(page, { x: word.right - 1, y: mid(word) }, { x: word.left + 1, y: mid(word) });
  await page.locator('.term-host').first().screenshot({ path: info.outputPath('hebrew-word.png') });
  expect(await selected(page)).toBe('המפתח');
  const rects = await painted(page);
  expect(Math.min(...rects.map(r => r.left))).toBeGreaterThan(word.left - 3);
  expect(Math.max(...rects.map(r => r.right))).toBeLessThan(word.right + 3);
  // The selection itself never moves the text.
  const after = await box(page, 'המפתח');
  expect(Math.abs(after.left - word.left)).toBeLessThan(2);
});

test('a selection to the end of a Hebrew row leaves the text in place', async ({ page }, info) => {
  await open(page);
  const start = await box(page, 'אם משהו'), end = await box(page, 'הלוג.');
  await drag(page, { x: start.right - 1, y: mid(start) }, { x: end.left - 120, y: mid(end) });
  await page.locator('.term-host').first().screenshot({ path: info.outputPath('hebrew-row.png') });
  expect((await selected(page)).trimEnd()).toBe('אם משהו נכשל, שלח לי את הלוג.');
  const after = await box(page, 'אם משהו');
  expect(Math.abs(after.right - start.right)).toBeLessThan(2);
  const rects = await painted(page);
  expect(Math.max(...rects.map(r => r.right))).toBeLessThan(start.right + 3);
  expect(Math.min(...rects.map(r => r.left))).toBeLessThan(end.left + 3);
});

test('blanks after a Hebrew row are selected beside it, never over it', async ({ page }, info) => {
  await open(page);
  const text = await box(page, 'שורה עם רווחים בסוף');
  await drag(page, { x: text.left - 60, y: mid(text) }, { x: text.left - 4, y: mid(text) });
  await page.locator('.term-host').first().screenshot({ path: info.outputPath('blanks.png') });
  expect((await selected(page)).trim()).toBe('');
  const after = await box(page, 'שורה עם רווחים בסוף');
  expect(Math.abs(after.left - text.left)).toBeLessThan(2);
  for (const r of await painted(page)) expect(r.right).toBeLessThan(text.left + 3);
});

test('blanks at the end of a Hebrew row do not move it', async ({ page }) => {
  await open(page);
  const plain = await box(page, 'אם משהו'), padded = await box(page, 'שורה עם');
  expect(Math.abs(plain.right - padded.right)).toBeLessThan(2);
});

test('a selection over several Hebrew and English rows copies them in reading order', async ({ page }, info) => {
  await open(page);
  const start = await box(page, 'כבר'), end = await box(page, 'Done');
  await drag(page, { x: start.right - 1, y: mid(start) }, { x: end.right - 1, y: mid(end) });
  await page.locator('.term-host').first().screenshot({ path: info.outputPath('several-rows.png') });
  const text = await selected(page);
  expect(text.startsWith('כבר ב-develop.')).toBe(true);
  expect(text).toContain('אם משהו נכשל, שלח לי את הלוג.');
  expect(text.endsWith('Done')).toBe(true);
});

test('double-click selects the Hebrew word, and a path inside a Hebrew row opens', async ({ page }) => {
  await open(page);
  const word = await box(page, 'הדרישה');
  await page.mouse.dblclick((word.left + word.right) / 2, mid(word));
  await expect.poll(() => selected(page)).toContain('הדרישה');
  const path = await box(page, 'src/view.ts');
  await page.mouse.move(path.left + 6, mid(path));
  await expect(page.locator('.xterm-screen')).toHaveClass(/xterm-cursor-pointer/);
  await page.mouse.click(path.left + 6, mid(path));
  await expect(page.getByLabel('Opened file')).toContainText('/work/a/src/view.ts');
});

test('rows without right-to-left text keep the exact column grid', async ({ page }) => {
  await open(page);
  const all = await box(page, LINES[0]), bar = await box(page, '| row');
  const cell = (all.right - all.left) / LINES[0].length;
  expect(Math.abs(bar.left - all.left - 16 * cell)).toBeLessThan(1.5);
  await expect(page.locator('.xterm-rows > div.bidi')).toHaveCount(LINES.length - 2);
});
