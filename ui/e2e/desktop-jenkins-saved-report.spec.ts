import { test, expect } from '@playwright/test';
import { spawnSync } from 'node:child_process';
import { writeFileSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { apiCtx } from './seed';
import { createProject, report, saveReport, status } from './securityReviewFixture';

test.use({ serviceWorkers: 'block' });

test('archived Jenkins links open the exact saved report even after later imports', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const worker = resolve('../dev/jenkins-sandbox/saved-report/job.mjs');
  const cwd = info.outputPath();
  function invoke(...args: string[]) {
    const run = spawnSync(process.execPath, [worker, ...args], { cwd, encoding: 'utf8' });
    expect(run.error).toBeUndefined();
    expect(run.stdout + run.stderr).toBe('');
    return run.status;
  }
  try {
    const project = await createProject(ctx, base, 'Archive fixture', 4);
    const older = await saveReport(ctx, project, report(1));
    const newer = await saveReport(ctx, project, report(3));
    expect(newer.scanId).not.toBe(older.scanId);
    for (const [number, target, size, expected] of [['51', older, 1, 0], ['52', newer, 3, 1]] as const) {
      const { counts } = await status(ctx, target.saved, size, size);
      const input = join(cwd, 'input-' + number + '.json');
      writeFileSync(input, JSON.stringify({ base, project: project.id, scan: target.scanId, counts,
        privateComment: 'private fixture note', sourceText: 'private fixture text' }));
      expect(invoke('prepare', number, 'pass', input)).toBe(0);
      expect(invoke('check', number, 'pass', '1')).toBe(expected);
      const artifact = (name: string) => readFileSync(join(cwd, 'saved-review-' + number, name), 'utf8');
      for (const name of ['summary.json', 'result.json', 'expected.json', 'manifest.json', 'policy.json', 'index.html']) {
        expect(artifact(name)).not.toContain('private fixture');
      }
      const exact = target.saved + '/report?format=markdown';
      expect(JSON.parse(artifact('summary.json'))).toMatchObject({
        version: 1, mode: 'saved_counts', status: expected ? 'policy_failed' : 'passed', exit: expected, report: exact,
      });
      await page.setContent(artifact('index.html'));
      const link = page.getByRole('link', { name: 'Open the saved Otto report' });
      await expect(link).toHaveAttribute('href', exact);
      // Use the disposable daemon's normal test context for the read. The
      // artifact itself carries no authentication material.
      const address = await link.getAttribute('href');
      expect(address).toBe(exact);
      const response = await ctx.get(address!);
      await expect(response).toBeOK();
      expect(await response.text()).toContain('**Scan ID:** `' + target.scanId + '`');
    }
  } finally { await ctx.dispose(); }
});
