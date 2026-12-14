import { expect, type APIRequestContext, type Page } from '@playwright/test';
import { realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { tempDir } from './seed';

export function report(size: number) {
  const results = Array.from({ length: size }, (_, i) => ({
    ruleId: `sample-${String(i + 1).padStart(5, '0')}`,
    level: 'warning',
    message: { text: 'Example for report review' },
    locations: [{ physicalLocation: {
      artifactLocation: { uri: 'sample.txt' },
      region: { startLine: i + 1 },
    } }],
  }));
  return { version: '2.1.0', runs: [{ tool: { driver: { name: 'fixture' } }, results }] };
}

export async function createProject(ctx: APIRequestContext, base: string, name: string, size: number) {
  const root = realpathSync(tempDir('otto-security-scale-'));
  writeFileSync(join(root, 'sample.txt'), 'example\n'.repeat(size));
  const projects = `${base}/api/v1/ide/projects`;
  const created = await ctx.post(projects, { data: { name, primary_root: root, folders: [root], pinned: true } });
  await expect(created).toBeOK();
  const id: string = (await created.json()).project.id;
  return { id, root, security: `${projects}/${id}/security` };
}

export async function openProject(page: Page, project: { id: string }, name: string) {
  await page.addInitScript(pid => {
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto.ide.activeProjectId.v1', pid);
  }, project.id);
  await page.goto('/#/ide');
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 30_000 });
  if (!(await switcher.textContent())?.includes(name)) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: name }).first().click();
  }
  await expect(switcher).toContainText(name);
}

export async function saveReport(ctx: APIRequestContext, project: Awaited<ReturnType<typeof createProject>>, sarif: ReturnType<typeof report>) {
  const { id, security } = project;
  const start = performance.now();
  const imported = await ctx.post(`${security}/manage`, { data: { action: 'import_sarif', sarif } });
  const importMs = Math.round(performance.now() - start);
  await expect(imported).toBeOK();
  const { scan_id: scanId, counts } = await imported.json();
  return { id, security, scanId, counts, saved: `${security}/scans/${scanId}`, importMs };
}

export async function status(ctx: APIRequestContext, saved: string, size: number, open: number, falsePositives = 0) {
  const t = performance.now();
  const res = await ctx.get(`${saved}/review-status`);
  const elapsed = Math.round(performance.now() - t);
  await expect(res).toBeOK();
  const counts = await res.json();
  expect(counts).toMatchObject({
    total: size, open, in_progress: 0, not_relevant: size - open, false_positives: falsePositives, truncated: false,
  });
  return { elapsed, total: counts.total as number, counts };
}
