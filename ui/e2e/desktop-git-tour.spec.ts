import { test, expect, type Page } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { layoutReport } from './layout-sound';

// G-568 + G-577 — a tour of the Git page in MOCK mode at 1440, 1024 and 780 px,
// light and dark. Every stop checks the layout is sound (e2e/layout-sound.ts:
// no overlapping controls, nothing unreachable, no tiny targets, dialogs can
// close) and, when OTTO_TOUR_DIR is set, saves `<stop>-<width>-<scheme>.png`
// there. Two runs pair up by file name: `node e2e/tour-pairs.mjs <before> <after>`.

const TOUR_DIR = process.env.OTTO_TOUR_DIR;
const WIDTHS = [1440, 1024, 780] as const;
const SCHEMES = ['light', 'dark'] as const;
/** The Git page's compact controls are 20–22 px (small buttons, row actions);
 *  the tour holds a 16 px floor, the helper's own default stays 24 px. */
const MIN_TARGET = 16;

/** What the first run found (2026-12-09), each for the lane owning the
 *  control. Reported as annotations, so the tour fails on NEW problems only;
 *  delete a line once its control is fixed. */
const KNOWN: [RegExp, string][] = [
  [/"Select (main|develop)" is \d+×1\d px/, 'UG: graph ref chips are 15 px tall'],
  [/"(Un)?[Ss]tage .*" is 13×13 px/, 'UW: staging checkboxes are 13 px'],
  [/"Select #\d+"/, 'UP: the PR row checkbox is 14 px and sits on the row button'],
  [/"Mark .* as viewed" is 12×12 px/, 'UD: viewed checkboxes are 12 px'],
  [/"Open the Otto bar" \(clipped out of sight\)/, 'shell: the Otto bar button is clipped away but still rendered'],
  [/"tabs-more" overlaps button "Focus"/, 'UT: at 780 px the tab overflow button overlaps Focus'],
  [/"(Hide viewed files|Files actions)" overlaps button "[•+] /, 'UP: at 780 px the file tree header covers its first rows'],
];

interface Stop {
  name: string;
  path: string;
  /** Waits until the stop has painted its content. */
  ready: (page: Page) => Promise<void>;
}

const prOpen = async (p: Page) => {
  await expect(p.locator('.prd-title')).toBeVisible({ timeout: 15_000 });
  // The list regroups once #51's checks arrive: measure after that.
  await expect(p.getByRole('region', { name: 'Needs you' }).locator('.pr-row')).toHaveCount(2);
};
const STOPS: Stop[] = [
  { name: 'history', path: '/#/git/rep_otto', ready: async (p) => expect(p.locator('.center').getByText('initial commit')).toBeVisible({ timeout: 15_000 }) },
  { name: 'pr-summary', path: '/#/git/rep_otto/pr/51', ready: prOpen },
  {
    name: 'pr-files',
    path: '/#/git/rep_otto/pr/51',
    ready: async (p) => {
      await prOpen(p);
      await p.getByRole('tab', { name: 'Files', exact: true }).click();
      await expect(p.locator('.dfile-head').first()).toBeVisible();
    },
  },
];

/** Until the page stops changing for 400 ms (lazy panels, skeletons). */
const settle = (page: Page) =>
  page.evaluate(
    () =>
      new Promise<void>((done) => {
        let t = setTimeout(finish, 400);
        const mo = new MutationObserver(() => { clearTimeout(t); t = setTimeout(finish, 400); });
        const cap = setTimeout(finish, 5000);
        function finish() { mo.disconnect(); clearTimeout(cap); done(); }
        mo.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
      }),
  );

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_rail_expanded', '0');
  });
});

for (const scheme of SCHEMES) {
  for (const width of WIDTHS) {
    test(`Git tour at ${width} px, ${scheme}: every stop is laid out soundly`, async ({ page }, testInfo) => {
      await page.addInitScript((s) => localStorage.setItem('otto_scheme', s), scheme);
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ reducedMotion: 'reduce' });
      const fresh: string[] = [];
      for (const stop of STOPS) {
        await page.goto(stop.path);
        await stop.ready(page);
        await settle(page);
        for (const p of await layoutReport(page, '.center', { minSize: MIN_TARGET })) {
          const known = KNOWN.find(([re]) => re.test(p));
          if (!known) fresh.push(`${stop.name}: ${p}`);
          else if (!testInfo.annotations.some((a) => a.description === known[1])) testInfo.annotations.push({ type: 'known layout finding', description: known[1] });
        }
        if (TOUR_DIR) {
          mkdirSync(TOUR_DIR, { recursive: true });
          // The page body only: the status bar's clock would differ run to run.
          await page.locator('.center').screenshot({ path: join(TOUR_DIR, `${stop.name}-${width}-${scheme}.png`), animations: 'disabled', caret: 'hide' });
        }
      }
      expect(fresh, fresh.join('\n')).toEqual([]);
    });
  }
}

test('the tour is not vacuous: a toolbar button pushed onto its neighbour is caught', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(STOPS[0].path);
  await STOPS[0].ready(page);
  await page.getByRole('button', { name: 'Stash', exact: true }).evaluate((b) => { b.style.transform = 'translateX(-40px)'; });
  expect((await layoutReport(page, '.center', { minSize: MIN_TARGET })).filter((p) => p.includes('"Stash"') && p.includes('overlaps'))).not.toEqual([]);
});
