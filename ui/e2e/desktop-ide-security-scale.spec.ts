import { expect, test, type Page } from '@playwright/test';
import { randomUUID } from 'node:crypto';
import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync, statfsSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';
import { createProject, openProject, report, saveReport, status } from './securityReviewFixture';

// Exercise saved reports end to end. No scanner, network target or mocked routes.
test.use({ serviceWorkers: 'block' });

// Use the browser frame clock for changes in the result set. Playwright's
// assertion retries have increasing delays, unsuitable for measuring latency.
async function waitForGroups(page: Page, count: number) {
  await page.waitForFunction(n => {
    const rows = document.querySelectorAll('[data-testid="security-finding-group"]');
    return rows.length === n && rows[0].getBoundingClientRect().height > 0;
  }, count, { timeout: 30_000 });
}

// Keep evidence collection outside the timed interactions. These fixtures
// exercise the saved-review path against the throwaway daemon.
async function captureReview(page: Page, size: number, state: string) {
  const dir = process.env.OTTO_E2E_REVIEW_SHOTS;
  if (!dir) return;
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme, reducedMotion: 'reduce' });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
    await expect(page.locator('.toast.error')).toHaveCount(0);
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1)).toBe(true);
    await page.screenshot({ path: join(dir, size + '-' + state + '-' + colorScheme + '.png'), animations: 'disabled' });
  }
}

for (const size of [170, 1_000, 10_000]) {
  test(`saved Security report with ${size} groups can be filtered and reviewed in one request`, async ({ page }, info) => {
    test.setTimeout(120_000);
    const name = `Report ${size} ${info.repeatEachIndex}`;
    const { ctx, base } = await apiCtx();
    try {
      const project = await createProject(ctx, base, name, size);
      const { security, scanId, saved, importMs } = await saveReport(ctx, project, report(size));

      // A stale member must leave even valid members untouched.
      if (size === 170) {
        const detail = await ctx.get(saved);
        await expect(detail).toBeOK();
        const first = (await detail.json()).findings[0].fingerprint;
        const rejected = await ctx.post(`${security}/manage`, { data: {
          action: 'dismiss_findings', scan_id: scanId, fingerprints: [first, 'missing'], reason: 'Stale selection',
        } });
        expect(rejected.status()).toBe(409);
      }
      const { elapsed: statusMs } = await status(ctx, saved, size, size);
      await openProject(page, project, name);
      const securityButton = page.getByRole('button', { name: 'Security', exact: true });
      const panel = page.getByTestId('ide-security-page');
      const groups = panel.getByTestId('security-finding-group');
      const search = panel.getByRole('searchbox', { name: 'Search findings' });
      await expect(securityButton).toBeVisible();
      const opened = performance.now();
      await securityButton.click();
      await waitForGroups(page, 100);
      const openMs = Math.round(performance.now() - opened);
      await expect(search).toBeEditable();
      await expect(panel).toContainText(`Showing ${size} groups (${size} findings)`);

      const target = `sample-${String(size).padStart(5, '0')}`;
      const filtered = performance.now();
      await search.fill(target);
      await waitForGroups(page, 1);
      const filterMs = Math.round(performance.now() - filtered);
      await expect(groups).toContainText(target);
      await captureReview(page, size, 'filtered');
      await search.clear();
      await expect(groups).toHaveCount(100);
      await groups.first().getByRole('checkbox').check();
      await panel.getByRole('button', { name: 'Select all matching' }).click();
      await expect(panel).toContainText(`${size} findings selected · ${size - 100} outside displayed groups`);
      await captureReview(page, size, 'all-matching');
      await panel.getByRole('button', { name: `Suppress selected (${size})` }).click();
      const dialog = page.getByRole('dialog');
      await dialog.getByRole('textbox').fill('Reviewed sample');
      const markAll = dialog.getByRole('checkbox', { name: 'Mark all as false positives' });
      await expect(markAll).not.toBeChecked();
      const flagged = size === 170;
      if (flagged) await markAll.check();
      const commands: { fingerprints: string[]; false_positive?: boolean }[] = [];
      page.on('request', request => {
        if (request.url().endsWith('/security/manage') && request.method() === 'POST') commands.push(request.postDataJSON());
      });
      const sent = performance.now();
      await dialog.getByRole('button', { name: 'Suppress', exact: true }).click();
      const reviewed = `0 in progress · ${size} not relevant`;
      await page.waitForFunction(text =>
        document.querySelector('[data-testid="ide-security-page"]')?.textContent?.includes(text),
      reviewed, { timeout: 30_000 });
      const reviewMs = Math.round(performance.now() - sent);
      await expect(groups).toHaveCount(0);
      expect(commands).toHaveLength(1);
      expect(commands[0]).toMatchObject({ action: 'dismiss_findings', scan_id: scanId, reason: 'Reviewed sample' });
      expect(commands[0].false_positive ?? false).toBe(flagged);
      expect(new Set(commands[0].fingerprints).size).toBe(size);
      const { elapsed: reviewedStatusMs } = await status(ctx, saved, size, 0, flagged ? size : 0);

      await page.reload();
      await expect(panel).toContainText(reviewed, { timeout: 30_000 });
      await expect(panel).toContainText('No open findings among loaded results');
      await captureReview(page, size, 'after-reload');
      if (flagged) {
        await expect(panel).toContainText(`(${size} false positives)`);
        await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
        const exporting = page.waitForEvent('download');
        await page.getByText('Export review counts (JSON)', { exact: true }).click();
        const file = await exporting;
        expect(file.suggestedFilename()).toBe(`otto-review-status-${scanId}.json`);
        const path = await file.path();
        expect(JSON.parse(readFileSync(path, 'utf8'))).toEqual({
          total: size, open: 0, in_progress: 0, not_relevant: size,
          false_positives: size, truncated: false, skipped_engines: 0,
        });
        const result = JSON.parse(execFileSync(process.execPath,
          ['scripts/security-review-status.mjs', '--max-open', '0', path], { encoding: 'utf8' }));
        expect(result).toMatchObject({ status: 'passed', counts: { open: 0, false_positives: size } });
        if (process.env.OTTO_E2E_REVIEW_SHOTS) {
          writeFileSync(join(process.env.OTTO_E2E_REVIEW_SHOTS, 'before.json'), JSON.stringify(result));
        }
      }
      await expect(groups).toHaveCount(0);
      await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
      await expect(groups).toHaveCount(100);
      await expect(groups.first().getByRole('checkbox')).toBeDisabled();
      await expect(groups.filter({ hasText: 'False positive' })).toHaveCount(flagged ? 100 : 0);
      if (flagged) {
        // Same reason, but a stale tab did not see the false-positive decision.
        const reopen = (false_positive: boolean) => ctx.post(`${security}/manage`, { data: {
          action: 'review_finding', scan_id: scanId, fingerprint: commands[0].fingerprints[0],
          previous: { state: 'not_relevant', reason: 'Reviewed sample', false_positive },
          decision: { state: 'reopen' },
        } });
        expect((await reopen(false)).status()).toBe(409);
        await status(ctx, saved, size, 0, size);
        await expect(await reopen(true)).toBeOK();
        await status(ctx, saved, size, 1, size - 1);
        // Export from the UI after reopening a single location. CI must use
        // the same full counts, including the 169 hidden reviewed locations.
        await page.reload();
        await expect(groups).toHaveCount(1);
        await expect(panel).toContainText('169 not relevant');
        await expect(panel).not.toContainText('No open findings among loaded results');
        await captureReview(page, size, 'one-reopened');
        const downloading = page.waitForEvent('download');
        await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
        await page.getByText('Export review counts (JSON)', { exact: true }).click();
        const next = await (await downloading).path();
        const ci = spawnSync(process.execPath, ['scripts/security-review-status.mjs', '--max-open', '0', next], { encoding: 'utf8' });
        expect(ci.status).toBe(1);
        expect(JSON.parse(ci.stdout)).toMatchObject({
          status: 'policy_failed', counts: { total: 170, open: 1, not_relevant: 169, false_positives: 169 },
        });
        if (process.env.OTTO_E2E_REVIEW_SHOTS) {
          writeFileSync(join(process.env.OTTO_E2E_REVIEW_SHOTS, 'after.json'), ci.stdout);
        }
      }
      const measurements = { size, importMs, statusMs, openMs, filterMs, reviewMs, reviewedStatusMs };
      console.log('Security report', JSON.stringify(measurements));
      await info.attach('security-report-timings', { body: JSON.stringify(measurements), contentType: 'application/json' });
    } finally {
      await ctx.dispose();
    }
  });
}

// Opt in explicitly. Keep the large request bodies out of Playwright trace files.
const millions = process.env.OTTO_E2E_SECURITY_MILLION;
if (millions === '1' || millions === '10') {
  const projects = millions === '10' ? 1_000 : 100;
  const batchSize = millions === '10' ? 4 : 1;
  const label = millions === '10' ? 'ten million' : 'one million';
  test.use({ trace: 'off' });
  test.describe('Security storage', () => {
    test(`${label} saved findings across ${projects} projects`, async ({}, info) => {
      test.setTimeout(millions === '10' ? 1_200_000 : 300_000);
      const freeMiB = () => {
        const { bsize, bavail } = statfsSync(tmpdir());
        return Math.floor(bsize * bavail / (1024 * 1024));
      };
      const beforeMiB = freeMiB();
      const size = 10_000;
      const fixture = report(size);
      const reports: Awaited<ReturnType<typeof saveReport>>[] = [];
      const { ctx, base } = await apiCtx();
      try {
        // Bound concurrent requests and reuse the same fixture in distinct roots.
        const start = performance.now();
        for (let i = 0; i < projects; i += batchSize) {
          // Import immediately after each create. Waiting for every create in
          // the batch would mask races in the daemon's project cache.
          const batch = Array.from({ length: Math.min(batchSize, projects - i) }, async (_, j) => {
            const project = await createProject(ctx, base, `Storage sample ${i + j + 1}`, size);
            return saveReport(ctx, project, fixture);
          });
          reports.push(...await Promise.all(batch));
          if (reports.length % 100 === 0) {
            console.log('Stored reports', reports.length, Math.round(performance.now() - start), 'ms', freeMiB(), 'MiB free');
          }
        }
        const storeMs = Math.round(performance.now() - start);
        expect(new Set(reports.map(row => row.id)).size).toBe(projects);
        expect(new Set(reports.map(row => row.scanId)).size).toBe(projects);

        // Read *after* all imports. A report evicted by a subsequent write fails here.
        const snapshots = tempDir('otto-review-counts-');
        const readStart = performance.now();
        let total = 0;
        for (let i = 0; i < reports.length; i += batchSize) {
          const batch = reports.slice(i, i + batchSize).map(({ saved }) => status(ctx, saved, size, size));
          for (const [offset, result] of (await Promise.all(batch)).entries()) {
            total += result.total;
            writeFileSync(join(snapshots, `project-${i + offset}.json`), JSON.stringify(result.counts));
          }
        }
        const verifyMs = Math.round(performance.now() - readStart);
        expect(total).toBe(Number(millions) * 1_000_000);
        const ciStart = performance.now();
        const result = JSON.parse(execFileSync(process.execPath,
          ['scripts/security-review-status.mjs', '--projects', snapshots, '--max-open', String(size)], { encoding: 'utf8' }));
        const ciMs = Math.round(performance.now() - ciStart);
        expect(result).toEqual({ status: 'passed', projects, counts: { total, open: total, in_progress: 0,
          not_relevant: 0, false_positives: 0 }, delta: null, failures: [] });
        const measurements = { reports: reports.length, total, batchSize, storeMs, verifyMs, ciMs, beforeMiB, afterMiB: freeMiB() };
        console.log('Security storage', JSON.stringify(measurements));
        await info.attach('security-storage-timings', { body: JSON.stringify(measurements), contentType: 'application/json' });
      } finally {
        await ctx.dispose();
      }
    });
  });
}

// Real, ordinary lint output. Line 6 has two occurrences of the same rule.
// A rule update removed the two false positives on lines 2 and 3.
test('lint report round trip preserves the producer, independent same-line decisions and counts', async () => {
  const { ctx, base } = await apiCtx();
  try {
    const fixture = (name: string) => readFileSync(join('..', 'examples', 'security-review', 'lint', name), 'utf8');
    const project = await createProject(ctx, base, 'Lint report review', 8);
    writeFileSync(join(project.root, 'labels.ts'), fixture('labels.ts'));
    for (const [version, count] of [['8.69.0', 7], ['8.75.0', 5]] as const) {
      const input = JSON.parse(fixture('lint-' + version + '.sarif'));
      const { saved, security, scanId } = await saveReport(ctx, project, input);
      const response = await ctx.get(saved);
      await expect(response).toBeOK();
      const rows: { line: number; fingerprint: string; sarif_source: { start_column: number } }[] = (await response.json()).findings;
      expect(rows).toHaveLength(count);
      expect(new Set(rows.map(row => row.fingerprint)).size).toBe(count);
      await status(ctx, saved, count, count);
      for (const row of rows) expect(row.sarif_source).toMatchObject({ name: 'typescript-eslint', version });
      const sameLine = rows.filter(row => row.line === 6);
      expect(sameLine.map(row => row.sarif_source.start_column).sort()).toEqual([16, 47]);
      const incorrect = rows.filter(row => row.line === 2 || row.line === 3);
      if (incorrect.length) {
        await expect(await ctx.post(security + '/manage', { data: {
          action: 'dismiss_findings', scan_id: scanId, fingerprints: incorrect.map(row => row.fingerprint),
          reason: 'Expression returns a value, see typescript-eslint #12728', false_positive: true,
        } })).toBeOK();
      }
      await status(ctx, saved, count, 5, count - 5);
      await expect(await ctx.post(security + '/manage', { data: {
        action: 'dismiss_findings', scan_id: scanId, fingerprints: [sameLine[0].fingerprint],
        reason: 'Reviewed first occurrence',
      } })).toBeOK();
      await status(ctx, saved, count, 4, count - 5);
      const exported = await ctx.get(saved + '/sarif');
      await expect(exported).toBeOK();
      const { runs } = await exported.json();
      expect(runs[0].results).toHaveLength(count);
      for (const item of input.runs[0].results) {
        expect(runs[0].results).toContainEqual(expect.objectContaining({
          ruleId: item.ruleId, level: item.level,
          properties: expect.objectContaining({ ottoSource: { name: 'typescript-eslint', version } }),
          locations: [expect.objectContaining({ physicalLocation: expect.objectContaining({
            region: item.locations[0].physicalLocation.region,
          }) })],
        }));
      }
    }
  } finally {
    await ctx.dispose();
  }
});

test('incomplete imports cannot produce a green CI result even when zero results could be saved', async () => {
  const { ctx, base } = await apiCtx();
  try {
    const project = await createProject(ctx, base, 'Partial SARIF review', 1);
    const data = report(1);
    data.runs[0].results[0].locations[0].physicalLocation.artifactLocation.uri = '/outside/sample.txt';
    const first = await saveReport(ctx, project, data);
    expect(first.counts).toEqual({
      received: 1, saved: 0, duplicates: 0, non_findings: 0, unsupported_locations: 1, incomplete_runs: 0,
    });
    const detail = await ctx.get(first.saved);
    await expect(detail).toBeOK();
    expect((await detail.json()).scan.skipped[0].reason).toContain('Partial SARIF import');
    const review = await status(ctx, first.saved, 0, 0);
    expect(review.counts.skipped_engines).toBe(1);
    const file = join(project.root, 'review-counts.json');
    writeFileSync(file, JSON.stringify(review.counts));
    const ci = spawnSync(process.execPath, ['scripts/security-review-status.mjs', '--max-open', '0', file], { encoding: 'utf8' });
    expect(ci.status).toBe(2);
    expect(JSON.parse(ci.stdout).status).toBe('incomplete');

    const exported = await ctx.get(first.saved + '/sarif');
    await expect(exported).toBeOK();
    const second = await saveReport(ctx, project, await exported.json());
    expect(second.counts.incomplete_runs).toBe(1);
    expect((await status(ctx, second.saved, 0, 0)).counts.skipped_engines).toBe(1);
    const clean = await saveReport(ctx, project, report(0));
    expect((await status(ctx, clean.saved, 0, 0)).counts.skipped_engines).toBe(0);
  } finally {
    await ctx.dispose();
  }
});

test('duplicate priorities merge within a producer while independent tools stay visible', async () => {
  const { ctx, base } = await apiCtx();
  try {
    const project = await createProject(ctx, base, 'Independent reports', 3);
    const data = report(2);
    const original = data.runs[0];
    original.results.push({ ...original.results[0], level: 'error' });
    const other = report(1).runs[0];
    other.tool.driver.name = 'independent';
    data.runs.push(other);
    const { saved, counts } = await saveReport(ctx, project, data);
    expect(counts).toEqual({ received: 4, saved: 3, duplicates: 1, non_findings: 0, unsupported_locations: 0, incomplete_runs: 0 });
    const review = await status(ctx, saved, 3, 3);
    expect(review.counts.skipped_engines).toBe(0);
    const detail = await ctx.get(saved);
    await expect(detail).toBeOK();
    expect((await detail.json()).findings).toEqual(expect.arrayContaining([
      expect.objectContaining({ line: 1, severity: 'high', sarif_source: expect.objectContaining({ name: 'fixture' }) }),
      expect.objectContaining({ line: 1, severity: 'medium', sarif_source: expect.objectContaining({ name: 'independent' }) }),
    ]));
  } finally {
    await ctx.dispose();
  }
});

test('compare a local file with a saved report without sending or importing the candidate', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  try {
    const fixture = (name: string) => join('..', 'examples', 'security-review', 'lint', name);
    const name = 'Compare reports';
    const project = await createProject(ctx, base, name, 8);
    writeFileSync(join(project.root, 'labels.ts'), readFileSync(fixture('labels.ts')));
    const { saved } = await saveReport(ctx, project, JSON.parse(readFileSync(fixture('lint-8.69.0.sarif'), 'utf8')));
    await openProject(page, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(page.getByTestId('security-finding-group').first()).toBeVisible();
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByText('Compare with SARIF…', { exact: true }).click();
    const modal = page.getByRole('dialog', { name: 'Compare reports' });
    const input = modal.getByLabel('Report file');
    const sent: string[] = [];
    page.on('request', req => {
      if (req.url().includes('/security/manage') || req.postData()?.includes('private-label')) sent.push(req.url());
    });
    await input.setInputFiles({ name: 'invalid.json', mimeType: 'application/json', buffer: Buffer.from('private-label') });
    await expect(modal).toContainText('Choose a SARIF 2.1.0 JSON file');
    await expect(modal).not.toContainText('private-label');
    await input.setInputFiles(fixture('lint-8.75.0.sarif'));
    await expect(modal).toContainText('7 saved · 5 in file');
    await expect(modal).toContainText('Revision unverified');
    await expect(modal).toContainText('Saved only (2)');
    await expect(modal).toContainText('labels.ts:2:29');
    await expect(modal).toContainText('labels.ts:3:30');
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
      await page.screenshot({ path: info.outputPath('comparison-' + colorScheme + '.png'), animations: 'disabled' });
    }
    await expect(modal).toContainText('2 unresolved');
    const row = modal.getByRole('listitem').filter({ hasText: 'labels.ts:2:29' });
    await row.locator('summary').click();
    await row.getByLabel('Possible reason').selectOption('version');
    await row.getByLabel('Explanation').fill('The earlier rule reported a returned string.');
    await expect(modal).toContainText('2 unresolved');
    await row.getByLabel('Supporting evidence').fill('fixture-notes · position 2:29');
    await expect(modal).toContainText('1 unresolved');
    await row.getByLabel('Follow-up owner').fill('Reviewer');
    await page.screenshot({ path: info.outputPath('one-sided-note.png'), animations: 'disabled' });
    await page.keyboard.press('Escape');
    const guard = page.getByRole('dialog', { name: 'Discard note changes?' });
    await guard.getByRole('button', { name: 'Cancel' }).click();
    await expect(row.getByLabel('Follow-up owner')).toHaveValue('Reviewer');
    const download = page.waitForEvent('download');
    await modal.getByRole('button', { name: 'Export notes' }).click();
    const file = await (await download).path();
    const notes = JSON.parse(readFileSync(file, 'utf8'));
    expect(notes.unresolved).toBe(1);
    expect(notes.entries).toHaveLength(1);
    expect(notes.entries[0].source).toMatchObject({ line: 2, column: 29 });
    await input.setInputFiles(fixture('lint-8.75.0.sarif'));
    await expect(modal).toContainText('2 unresolved');
    await modal.getByLabel('Comparison notes').setInputFiles(file);
    await expect(modal).toContainText('1 unresolved');
    await expect(row.locator('summary')).toContainText('Version · Documented');
    await modal.getByRole('button', { name: 'Matched (5)' }).click();
    await expect(modal).toContainText('labels.ts:6:16');
    await expect(modal).toContainText('labels.ts:6:47');
    await input.setInputFiles(fixture('biome-2.6.11.sarif'));
    await expect(modal).toContainText('7 saved · 1 in file');
    await modal.getByLabel('Comparison notes').setInputFiles(file);
    await expect(modal).toContainText('this exact comparison');
    await modal.getByRole('button', { name: 'Same line (1)' }).click();
    await expect(modal).toContainText('Different tools');
    await expect(modal).toContainText('Different rules');
    await page.setViewportSize({ width: 390, height: 844 });
    await expect.poll(() => modal.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
    await page.screenshot({ path: info.outputPath('comparison-phone.png'), animations: 'disabled' });
    await page.keyboard.press('Escape');
    await expect(modal).toBeHidden();
    expect(sent).toEqual([]);
    await status(ctx, saved, 7, 7);
  } finally {
    await ctx.dispose();
  }
});

test('each recorded lint configuration retains all references through the daemon and offline comparison', async ({}, info) => {
  const { ctx, base } = await apiCtx();
  try {
    const project = await createProject(ctx, base, 'Recorded outputs', 8);
    const fixture = (name: string) => join('..', 'examples', 'security-review', 'lint', name);
    const source = readFileSync(fixture('labels.ts'));
    writeFileSync(join(project.root, 'labels.ts'), source);
    const revision = (await import('node:crypto')).createHash('sha256').update(source).digest('hex');
    const cases = { 'lint-8.69.0': 7, 'lint-8.75.0': 5, 'eslint-9.39.2': 3, 'biome-2.6.11': 1 };
    for (const [name, count] of Object.entries(cases)) {
      const origin = fixture(name + '.sarif');
      const input = JSON.parse(readFileSync(origin, 'utf8'));
      const { saved, counts } = await saveReport(ctx, project, input);
      expect(counts).toEqual({
        received: count, saved: count, duplicates: 0, non_findings: 0, unsupported_locations: 0, incomplete_runs: 0,
      });
      const response = await ctx.get(saved + '/sarif');
      await expect(response).toBeOK();
      const exported = info.outputPath(name + '-otto.sarif');
      writeFileSync(exported, await response.body());
      const raw = execFileSync(process.execPath, [
        'scripts/compare-review-reports.mjs', origin, exported,
        '--left-repo', 'lint-fixture', '--left-revision', revision,
        '--right-repo', 'lint-fixture', '--right-revision', revision, '--details',
      ], { encoding: 'utf8' });
      const comparison = JSON.parse(raw);
      expect(comparison.status).toBe('ok');
      expect(comparison.counts).toEqual({
        preciseCommon: count, leftOnly: 0, rightOnly: 0, ambiguousLines: 0, priorityDifferences: 0,
        suppressionDifferences: 0, multiplicityDifferences: 0,
      });
      writeFileSync(info.outputPath(name + '-roundtrip.json'), raw);
    }
  } finally {
    await ctx.dispose();
  }
});

test('review history retains a time-limited decision after reload and manual restore', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  const dir = process.env.OTTO_E2E_REVIEW_SHOTS;
  const name = `History ${info.project.name} ${randomUUID()}`;
  const dialog = page.getByRole('dialog', { name: 'Review history' });
  const history = page.getByRole('button', { name: 'Review history', exact: true });
  const panel = page.getByTestId('ide-security-page');
  const capture = async (state: string) => {
    if (!dir) return;
    await page.screenshot({ path: join(dir, `${info.project.name}-${state}.png`), animations: 'disabled' });
  };
  try {
    const project = await createProject(ctx, base, name, 1);
    const { saved } = await saveReport(ctx, project, report(1));
    await openProject(page, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await history.focus();
    await page.keyboard.press('Enter');
    await expect(dialog).toContainText('No recorded changes');
    await capture('empty');
    await page.keyboard.press('Escape');
    await expect(history).toBeFocused();
    await history.click();
    await dialog.getByRole('button', { name: 'Set review date…' }).click();
    await dialog.getByLabel('Review again on').fill('2099-06-10');
    const input = dialog.getByLabel('Reason');
    const save = dialog.getByRole('button', { name: 'Save review date' });
    await input.fill('א'.repeat(401));
    await expect(save).toBeDisabled();
    await expect(dialog).toContainText('800 bytes');
    await input.fill('Design review pending');
    await capture('form');
    await save.click();
    await expect(dialog).toBeHidden();
    await status(ctx, saved, 1, 0);
    await page.reload();
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await history.click();
    await expect(dialog.getByRole('listitem')).toHaveCount(1);
    await expect(dialog).toContainText('Design review pending');
    await expect(dialog).toContainText('2099');
    await expect(dialog).toContainText('This report only');
    await page.emulateMedia({ colorScheme: 'dark' });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', 'dark');
    await capture('kept');
    await dialog.getByRole('button', { name: 'Restore finding' }).click();
    await expect(dialog).toBeHidden();
    await status(ctx, saved, 1, 1);
    await expect(panel.getByRole('button', { name: 'Suppress', exact: true })).toBeEnabled();
    await expect(panel.getByRole('button', { name: 'Restore finding', exact: true })).toHaveCount(0);
    await history.click();
    await expect(dialog.getByRole('listitem')).toHaveCount(2);
    await expect(dialog.getByRole('listitem').first()).toContainText('Deferred → Open');
    await expect(dialog.getByRole('listitem').first()).toContainText('Design review pending');
    await capture('restored');
    await page.setViewportSize({ width: 375, height: 650 });
    await expect(dialog).toBeVisible();
    await expect.poll(() => dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
    await capture('narrow');
    expect(errors).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});

test('review selection reconciles a competing edit and a lost reply without resubmitting', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const name = `Selection ${info.project.name} ${randomUUID()}`;
  const dir = process.env.OTTO_E2E_REVIEW_SHOTS;
  try {
    const project = await createProject(ctx, base, name, 3);
    const { security, scanId, saved } = await saveReport(ctx, project, report(3));
    await openProject(page, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups).toHaveCount(3);
    const before = await (await ctx.get(saved)).json();
    const fingerprints: string[] = before.findings.map((item: { fingerprint: string }) => item.fingerprint);
    await groups.nth(0).getByRole('checkbox').check();
    await groups.nth(1).getByRole('checkbox').check();
    const commands: string[][] = [];
    await page.route('**/security/manage', async route => {
      const command = route.request().postDataJSON();
      if (command.action !== 'dismiss_findings') return route.continue();
      commands.push(command.fingerprints);
      if (commands.length === 1) {
        // Commit another review between confirmation and our transaction.
        await expect(await ctx.post(`${security}/manage`, { data: {
          action: 'review_finding', scan_id: scanId, fingerprint: command.fingerprints[0],
          decision: { state: 'not_relevant', reason: 'Reviewed independently' },
        } })).toBeOK();
        return route.continue();
      }
      // Let the real write commit, then lose its reply at the browser boundary.
      await expect(await route.fetch()).toBeOK();
      await route.abort('failed');
    });
    const submit = async (n: number) => {
      await panel.getByRole('button', { name: `Suppress selected (${n})` }).click();
      const prompt = page.getByRole('dialog');
      await prompt.getByRole('textbox').fill('Reviewed together');
      await prompt.getByRole('button', { name: 'Suppress', exact: true }).click();
    };
    await submit(2);
    await expect(groups).toHaveCount(2);
    await expect(panel.getByRole('button', { name: 'Suppress selected (1)' })).toBeVisible();
    await status(ctx, saved, 3, 2);
    if (dir) await page.screenshot({ path: join(dir, `${info.project.name}-conflict.png`) });
    await submit(1);
    await expect(groups).toHaveCount(1);
    await status(ctx, saved, 3, 1);
    await expect(panel.getByRole('button', { name: /Suppress selected/ })).toHaveCount(0);
    if (dir) await page.screenshot({ path: join(dir, `${info.project.name}-reply-lost.png`) });
    expect(commands).toEqual([commands[0], [commands[0][1]]]);
    for (const id of fingerprints) {
      const response = await ctx.get(`${saved}/review-history?fingerprint=${encodeURIComponent(id)}`);
      await expect(response).toBeOK();
      const { events } = await response.json();
      expect(events).toHaveLength(commands[0].includes(id) ? 1 : 0);
      if (events.length) expect(events[0].decision.reason).toBe(id === commands[0][0] ? 'Reviewed independently' : 'Reviewed together');
    }
  } finally {
    await ctx.dispose();
  }
});

test('linked work stays out of actionable exports and history retries without replaying a decision', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const name = `Linked work ${randomUUID()}`;
  const dir = process.env.OTTO_E2E_REVIEW_SHOTS;
  const capture = async (state: string) => {
    if (dir) await page.screenshot({ path: join(dir, `${info.project.name}-${state}.png`), animations: 'disabled' });
  };
  try {
    const project = await createProject(ctx, base, name, 1);
    const { saved, security, scanId } = await saveReport(ctx, project, report(1));
    const read = async (suffix: string) => {
      const res = await ctx.get(saved + suffix);
      await expect(res).toBeOK();
      return res.json();
    };
    const fingerprint = (await read('')).findings[0].fingerprint;
    const pending = { state: 'in_progress', repo_id: 'local-fixture', number: 72 };
    const change = async (previous: typeof pending | null) => {
      await expect(await ctx.post(security + '/manage', { data: {
        action: 'review_finding', scan_id: scanId, fingerprint, previous,
        decision: previous ? { state: 'reopen' } : pending,
      } })).toBeOK();
    };
    // A second page with only one older event catches repeated or skipped boundaries.
    for (let i = 0; i < 20; i++) {
      await change(null);
      await change(pending);
    }
    await change(null);
    const checkExports = async (linked: boolean) => {
      const open = linked ? 0 : 1;
      const counts = { open, in_progress: 1 - open, not_relevant: 0, false_positives: 0 };
      expect(await read('/review-status')).toMatchObject({ total: 1, ...counts });
      const json = await read('/report?format=json');
      expect(json.summary.review).toEqual(counts);
      expect(json.summary.total_findings).toBe(1);
      expect(Object.values<number>(json.summary.actionable_by_check).reduce((a, b) => a + b, 0)).toBe(open);
      const markdown = await (await ctx.get(saved + '/report?format=markdown')).text();
      expect(markdown).toContain(`| In progress | ${1 - open} |`);
      expect(markdown).toContain(`| Actionable findings | ${open} |`);
      const row = (await read('/sarif')).runs[0].results[0];
      expect(row.properties.ottoReview).toBe(linked ? 'in_progress' : 'open');
      expect(row.suppressions).toBeUndefined();
    };
    await checkExports(true);
    const scheme = info.project.name === 'desktop-webkit' ? 'dark' : 'light';
    await page.emulateMedia({ colorScheme: scheme });
    await openProject(page, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    const link = panel.getByRole('button', { name: /In progress · PR #72/ });
    await expect(link).toBeVisible();
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    await link.scrollIntoViewIfNeeded();
    await expect(link).toBeInViewport();
    await capture('linked');
    // Reads repeat a 503 by themselves right after boot: fail until Retry.
    let failing = true;
    await page.route('**/review-history?*', route => failing
      ? route.fulfill({ status: 503, json: { message: 'Temporarily unavailable' } }) : route.fallback());
    await panel.getByRole('button', { name: 'Review history', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Review history' });
    const retry = dialog.getByRole('button', { name: /retry/i });
    await expect(retry).toBeVisible();
    await capture('retry');
    await page.setViewportSize({ width: 375, height: 650 });
    await expect(retry).toBeInViewport();
    await capture('narrow-retry');
    failing = false;
    await retry.click();
    await expect(dialog.getByRole('listitem')).toHaveCount(40);
    await dialog.getByRole('button', { name: 'Load older changes' }).click();
    await expect(dialog.getByRole('listitem')).toHaveCount(41);
    await expect(dialog.getByRole('button', { name: 'Load older changes' })).toHaveCount(0);
    await expect.poll(() => dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await capture('older');
    await page.setViewportSize({ width: 1280, height: 800 });
    const restore = dialog.getByRole('button', { name: 'Restore finding' });
    await restore.scrollIntoViewIfNeeded();
    await capture('review-pr');
    await restore.click();
    await expect(dialog).toBeHidden();
    await expect(link).toHaveCount(0);
    await expect(panel.getByRole('button', { name: 'Suppress', exact: true })).toBeEnabled();
    await checkExports(false);
    await capture('reopened');
  } finally {
    await ctx.dispose();
  }
});

test('explicit review outcomes survive reload without increasing false positives', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const projectName = `Review decisions ${randomUUID()}`;
  const dir = process.env.OTTO_E2E_REVIEW_SHOTS;
  const capture = async (state: string) => {
    if (dir) await page.screenshot({ path: join(dir, `${info.project.name}-${state}.png`), animations: 'disabled' });
  };
  try {
    const project = await createProject(ctx, base, projectName, 1);
    const { saved } = await saveReport(ctx, project, report(1));
    const scheme = info.project.name === 'desktop-webkit' ? 'dark' : 'light';
    await page.emulateMedia({ colorScheme: scheme });
    await openProject(page, project, projectName);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const history = panel.getByRole('button', { name: 'Review history', exact: true });
    const dialog = page.getByRole('dialog', { name: 'Review history' });
    for (const [value, label] of [['confirmed', 'Confirmed'], ['accepted_risk', 'Accepted risk'], ['duplicate', 'Duplicate']]) {
      const confirmed = value === 'confirmed';
      await history.click();
      await dialog.getByRole('button', { name: 'Record decision…' }).click();
      await dialog.getByRole('combobox', { name: 'Decision', exact: true }).selectOption(value);
      const submit = dialog.getByRole('button', { name: 'Save decision' });
      if (confirmed) {
        await expect(dialog).toContainText('stays open');
      } else {
        await expect(submit).toBeDisabled();
        await dialog.getByLabel('Reason').fill(value === 'duplicate' ? 'Tracked in example #9' : 'Reviewed for the demo project');
      }
      await page.setViewportSize({ width: 390, height: 730 });
      await expect.poll(() => dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
      await expect(page.getByText(/^(Confirmation cleared|Finding restored)$/)).toHaveCount(0);
      await submit.scrollIntoViewIfNeeded();
      await capture(value + '-form');
      await page.setViewportSize({ width: 1280, height: 800 });
      await submit.click();
      await expect(dialog).toBeHidden();
      await status(ctx, saved, 1, confirmed ? 1 : 0);
      await page.reload();
      if (!confirmed) await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
      await expect(panel.getByText(label, { exact: true }).first()).toBeVisible();
      const json = await (await ctx.get(saved + '/report?format=json')).json();
      expect(Object.values(json.annotations.outcomes)).toEqual([value]);
      expect(json.summary.review.false_positives).toBe(0);
      const sarif = await (await ctx.get(saved + '/sarif')).json();
      expect(sarif.runs[0].results[0].properties.ottoReviewOutcome).toBe(value);
      await history.click();
      await expect(dialog.getByRole('listitem').first()).toContainText('Open → ' + label);
      await capture(value + '-recorded');
      await dialog.getByRole('button', { name: confirmed ? 'Clear confirmation' : 'Restore finding' }).click();
      await expect(dialog).toBeHidden();
      await status(ctx, saved, 1, 1);
      await expect(panel.getByRole('button', { name: 'Suppress', exact: true })).toBeEnabled();
    }
  } finally {
    await ctx.dispose();
  }
});
