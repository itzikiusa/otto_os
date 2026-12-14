import AxeBuilder from '@axe-core/playwright';
import { writeFile } from 'node:fs/promises';
import { expect, type Page, type TestInfo } from '@playwright/test';
import { expectNoHorizontalOverflow } from './helpers';

export async function capture(page: Page, info: TestInfo, name: string) {
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath(name + '.png'), animations: 'disabled' });
}

/** Strict even on routes without a baseline. Keep evidence for each transient state. */
export async function audit(page: Page, info: TestInfo, name: string) {
  await capture(page, info, name);
  const { violations } = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).analyze();
  const findings = violations.map(({ id, impact, nodes }) => ({
    id, impact, nodes: nodes.map(({ target, failureSummary }) => ({ target, failureSummary })),
  }));
  await writeFile(info.outputPath(name + '.json'), JSON.stringify(findings, null, 2));
  expect.soft(findings.filter(v => v.impact === 'critical' || v.impact === 'serious'), name).toEqual([]);
}
