// Security › Settings: the excluded-paths fields are lists. A reader must see a
// list of eight globs whole: no inner scrolling, no horizontal scrollbar, at
// the 120 % zoom the complaint came from. Real daemon, no mocks.
import { expect, test, type Locator } from '@playwright/test';
import { realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';
import { openProject } from './securityReviewFixture';

const GLOBS = [
  'vendor/**',
  '**/generated/**',
  '**/*.pb.go',
  'web/dist/**',
  'services/notifications/templates/localized/**/snapshots/**',
  '**/node_modules/**',
  'third_party/**',
  'docs/**/*.min.js',
];

/** What the box shows of its text, in its own CSS pixels. */
const box = (field: Locator) => field.evaluate((el: HTMLTextAreaElement) => {
  const cs = getComputedStyle(el);
  const px = (v: string) => parseFloat(v) || 0;
  return {
    lines: (el.clientHeight - px(cs.paddingTop) - px(cs.paddingBottom)) / px(cs.lineHeight),
    hiddenY: el.scrollHeight - el.clientHeight,
    hiddenX: el.scrollWidth - el.clientWidth,
    // A classic scrollbar takes its width out of the client box.
    bar: el.offsetWidth - el.clientWidth - px(cs.borderLeftWidth) - px(cs.borderRightWidth),
  };
});

async function expectAllVisible(field: Locator): Promise<void> {
  await expect(field).toBeVisible();
  const b = await box(field);
  expect(b.lines).toBeGreaterThanOrEqual(7.9);
  expect(b.hiddenY).toBeLessThanOrEqual(1);
  expect(b.hiddenX).toBeLessThanOrEqual(0);
  expect(b.bar).toBeLessThanOrEqual(1);
}

for (const size of [{ width: 1440, height: 900 }, { width: 1100, height: 750 }]) {
  test(`eight excluded globs are readable at once at ${size.width}x${size.height}, 120 %`, async ({ page }) => {
    const { ctx, base } = await apiCtx();
    const roots = ['globs-a-', 'globs-b-'].map((p) => realpathSync(tempDir(p)));
    for (const r of roots) writeFileSync(join(r, 'main.go'), 'package main\n');
    const name = `Globs ${size.width}`;
    const made = await ctx.post(`${base}/api/v1/ide/projects`, {
      data: { name, primary_root: roots[0], folders: roots, pinned: true },
    });
    await expect(made).toBeOK();
    const project = (await made.json()).project as { id: string };

    await page.setViewportSize(size);
    await page.addInitScript(() => localStorage.setItem('otto_zoom', '1.2'));
    await openProject(page, project, name);
    const open = async () => {
      await page.goto('/#/ide/security');
      const panel = page.getByTestId('security-settings-panel');
      const toggle = page.getByTestId('page-header').getByRole('button', { name: 'Settings', exact: true });
      if (!(await panel.isVisible())) await toggle.click();
      await expect(panel).toBeVisible();
      return panel;
    };
    const panel = await open();
    const everywhere = panel.getByTestId('security-excludes');
    const oneRepo = panel.getByTestId('security-repo-excludes');

    // Empty, the box already has room for the list; full, nothing hides.
    await expectAllVisible(everywhere);
    await expectAllVisible(oneRepo);
    await everywhere.fill(GLOBS.join('\n'));
    await oneRepo.fill(GLOBS.join('\n'));
    await expectAllVisible(everywhere);
    await expectAllVisible(oneRepo);

    await panel.getByRole('button', { name: 'Save settings' }).click();
    await expect.poll(async () => {
      const res = await ctx.get(`${base}/api/v1/ide/projects/${project.id}/security`);
      const { settings } = await res.json();
      return [settings.excludes, Object.values(settings.root_excludes ?? {})[0]];
    }).toEqual([GLOBS, GLOBS]);
  });
}
