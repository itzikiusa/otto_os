import { test, expect, type Page } from '@playwright/test';

// G-584 — PR Files run the LAZY diff in MOCK mode (ui/src/lib/api/mock-prs.ts
// `mockPrDiff`): one `summary=true` read paints the list, an expanded file
// reads only its own hunks, and the over-cap file's "Load anyway" asks for
// `full=true`. #52 carries a rename, a binary and an over-cap file.

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_rail_expanded', '0');
    // Mock mode answers inside `window.fetch`, so the network never sees these
    // calls: log every URL handed to the fetch the mock installs.
    const w = window as unknown as { fetch: typeof fetch; __apiLog: string[] };
    w.__apiLog = [];
    let current = window.fetch;
    Object.defineProperty(window, 'fetch', {
      configurable: true,
      get: () => current,
      set: (f: typeof fetch) => {
        current = (input, init) => {
          w.__apiLog.push(typeof input === 'string' ? input : input instanceof URL ? input.href : input.url);
          return f(input, init);
        };
      },
    });
  });
  await page.setViewportSize({ width: 1600, height: 950 });
});

const diffReads = (page: Page): Promise<string[]> =>
  page.evaluate(() => (window as unknown as { __apiLog: string[] }).__apiLog.filter((u) => u.includes('/prs/52/diff')));

test('Files reads a summary first, then one file at a time; Load anyway sends full=true', async ({ page }) => {
  await page.goto('/#/git/rep_otto/pr/52');
  await expect(page.locator('.prd-title')).toBeVisible({ timeout: 15_000 });
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  const heads = page.locator('.dfile-head');
  await expect(heads.filter({ hasText: 'players.json' })).toBeVisible();
  await expect(heads.filter({ hasText: 'logo.png' })).toBeVisible();

  const first = await diffReads(page);
  expect(first.filter((u) => u.includes('summary=true')), first.join('\n')).toHaveLength(1);
  expect(first.filter((u) => !u.includes('summary=true') && !u.includes('path=')), 'never the whole patch').toHaveLength(0);

  // An expanded file reads its own hunks, by path.
  await heads.filter({ hasText: 'parse.rs' }).click();
  await expect(page.locator('.diff-root')).toContainText('porcelain v2 uses tab separators');
  const perFile = await diffReads(page);
  expect(perFile.some((u) => u.includes('path=crates%2Fotto-git%2Fsrc%2Fparse.rs')), perFile.join('\n')).toBe(true);

  // The over-cap file offers "Load anyway", which asks for the whole file.
  await heads.filter({ hasText: 'players.json' }).click();
  await expect(page.getByRole('button', { name: 'Load anyway' })).toBeVisible();

  await page.getByRole('button', { name: 'Load anyway' }).click();
  await expect.poll(async () => (await diffReads(page)).some((u) => u.includes('players.json') && u.includes('full=true'))).toBe(true);
  await expect(page.locator('.diff-root')).toContainText('@@ -1,0 +1,6000 @@');
  expect((await diffReads(page)).filter((u) => u.includes('summary=true')), 'the list is read once').toHaveLength(1);
});
