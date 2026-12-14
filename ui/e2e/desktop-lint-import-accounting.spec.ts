// I11 / I12 / I14 on the isolated daemon with saved, non-security lint
// documents only (examples/security-review/lint) and generated fixture rows.
// No scanner runs, nothing leaves the machine, no rules are authored.
import { expect, test } from '@playwright/test';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { createProject, report, saveReport, status } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });
const fixture = (name: string) => readFileSync(join('..', 'examples', 'security-review', 'lint', name), 'utf8');
type Row = { line: number; fingerprint: string; sarif_source: { name: string; version?: string; start_column?: number } };

test('re-import keeps each report, its producer and version; history is never replaced', async ({}, info) => {
  const { ctx, base } = await apiCtx();
  try {
    const project = await createProject(ctx, base, 'Lint re-import', 8);
    writeFileSync(join(project.root, 'labels.ts'), fixture('labels.ts'));
    const scans = async () => ((await (await ctx.get(project.security)).json()).scans as { id: string; count: number }[]);
    const rows = async (saved: string): Promise<Row[]> => (await (await ctx.get(saved)).json()).findings;

    const a = await saveReport(ctx, project, JSON.parse(fixture('lint-8.69.0.sarif')));
    const b = await saveReport(ctx, project, JSON.parse(fixture('lint-8.75.0.sarif')));
    expect(a.counts).toEqual({ received: 7, saved: 7, duplicates: 0, non_findings: 0, unsupported_locations: 0, incomplete_runs: 0 });
    expect(b.counts).toEqual({ received: 5, saved: 5, duplicates: 0, non_findings: 0, unsupported_locations: 0, incomplete_runs: 0 });
    // A decision on the first report.
    const first = await rows(a.saved);
    await expect(await ctx.post(project.security + '/manage', { data: {
      action: 'dismiss_findings', scan_id: a.scanId, fingerprints: [first[0].fingerprint], reason: 'Fixture review',
    } })).toBeOK();
    await status(ctx, a.saved, 7, 6);

    // Re-import Otto's own export of the first report: the original producer and version survive.
    const exported = await (await ctx.get(a.saved + '/sarif')).json();
    writeFileSync(info.outputPath('lint-8.69.0-otto-export.sarif'), JSON.stringify(exported));
    expect(exported.runs[0].tool.driver.name).toBe('Otto');
    const c = await saveReport(ctx, project, exported);
    expect(c.counts).toMatchObject({ received: 7, saved: 7, incomplete_runs: 0 });
    const cRows = await rows(c.saved);
    expect(cRows).toHaveLength(7);
    for (const row of cRows) expect(row.sarif_source).toMatchObject({ name: 'typescript-eslint', version: '8.69.0' });
    expect(cRows.filter(r => r.line === 6).map(r => r.sarif_source.start_column).sort()).toEqual([16, 47]);
    // Gap made visible: Otto exports carry no repository identity yet.
    expect(exported.runs[0].versionControlProvenance).toBeUndefined();

    // Importing the identical file again creates another report, it does not overwrite the first.
    const d = await saveReport(ctx, project, JSON.parse(fixture('lint-8.69.0.sarif')));
    const ids = (await scans()).map(s => s.id);
    for (const s of [a, b, c, d]) expect(ids).toContain(s.scanId);
    expect(new Set([a.scanId, b.scanId, c.scanId, d.scanId]).size).toBe(4);
    expect(await rows(a.saved)).toHaveLength(7);
    await status(ctx, a.saved, 7, 6);
    for (const row of await rows(b.saved)) expect(row.sarif_source).toMatchObject({ name: 'typescript-eslint', version: '8.75.0' });
    writeFileSync(info.outputPath('reimport.json'), JSON.stringify({
      reports: { a: a.counts, b: b.counts, otto_export_reimport: c.counts, same_file_again: d.counts },
      history: ids.length, first_report_open_after_reimport: 6,
    }, null, 2));
  } finally {
    await ctx.dispose();
  }
});

test('I14 boundaries: 10,000 findings save, one more is refused whole, oversized bodies are refused, history and earlier reads are unchanged', async ({}, info) => {
  test.setTimeout(180_000);
  const { ctx, base } = await apiCtx();
  try {
    const project = await createProject(ctx, base, 'Report boundaries', 10_001);
    const scans = async () => ((await (await ctx.get(project.security)).json()).scans as { id: string }[]).length;
    const importRaw = (sarif: unknown) => ctx.post(project.security + '/manage', { data: { action: 'import_sarif', sarif } });
    const outcomes: Record<string, unknown> = {};

    // Last valid size.
    const last = await saveReport(ctx, project, report(10_000));
    expect(last.counts).toEqual({ received: 10_000, saved: 10_000, duplicates: 0, non_findings: 0, unsupported_locations: 0, incomplete_runs: 0 });
    await status(ctx, last.saved, 10_000, 10_000);
    outcomes.at_limit = { status: 200, counts: last.counts, ms: last.importMs };
    const before = await scans();

    // One entry beyond: refused as a whole, explicit message, nothing saved.
    const over = await importRaw(report(10_001));
    expect(over.status()).toBe(413);
    const overText = await over.text();
    expect(overText).toContain('exceeds 10,000 findings');
    expect(await scans()).toBe(before);
    outcomes.one_over = { status: over.status(), message: overText.slice(0, 200), saved_reports_added: 0 };

    // A duplicate still counts toward the cap before merging (recorded behaviour).
    const dup = report(10_000);
    dup.runs[0].results.push({ ...dup.runs[0].results[0] });
    const dupRes = await importRaw(dup);
    outcomes.limit_plus_duplicate = { status: dupRes.status() };
    expect(dupRes.status()).toBe(413);
    expect(await scans()).toBe(before);

    // Non-findings (passes) do not count toward the cap.
    const passes = report(10_000);
    for (let i = 0; i < 3; i++) passes.runs[0].results.push({ ...passes.runs[0].results[i], kind: 'pass' } as never);
    const withPasses = await saveReport(ctx, project, passes);
    expect(withPasses.counts).toMatchObject({ received: 10_003, saved: 10_000, non_findings: 3 });
    outcomes.limit_plus_passes = { status: 200, counts: withPasses.counts };

    // Body above 16 MiB: refused before parsing, nothing saved.
    const big = report(1) as ReturnType<typeof report> & { runs: { properties?: unknown }[] };
    big.runs[0].properties = { padding: 'x'.repeat(16 * 1024 * 1024 + 1) };
    const bigRes = await importRaw(big);
    expect(bigRes.status()).toBe(413);
    expect(await scans()).toBe(before + 1);
    outcomes.body_over_16_mib = { status: bigRes.status() };

    // A reader holding the earlier completed result still gets all of it.
    const again = await (await ctx.get(last.saved)).json();
    expect(again.findings).toHaveLength(10_000);
    expect(again.scan.truncated ?? false).toBe(false);
    await status(ctx, last.saved, 10_000, 10_000);
    writeFileSync(info.outputPath('boundaries.json'), JSON.stringify(outcomes, null, 2));
  } finally {
    await ctx.dispose();
  }
});

test('I14: an import interrupted by the client leaves either one complete report or none, never a partial one', async ({}, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const project = await createProject(ctx, base, 'Interrupted import', 10_000);
    const list = async () => ((await (await ctx.get(project.security)).json()).scans as { id: string; count: number; status: string }[]);
    const before = (await list()).length;
    // The client gives up after 5 ms; the daemon may or may not finish.
    const aborted = await ctx.post(project.security + '/manage', { data: { action: 'import_sarif', sarif: report(10_000) }, timeout: 5 })
      .then(() => 'completed before the timeout', (e: Error) => 'client aborted: ' + e.message.split('\n')[0].slice(0, 80));
    // Let any in-flight save land, then inspect every report.
    let after: Awaited<ReturnType<typeof list>> = [];
    await expect.poll(async () => { after = await list(); return after.length; }, { timeout: 15_000, intervals: [500, 1000, 2000] }).toBeGreaterThanOrEqual(before);
    // A fixed settle window: a server-side save may still land after the client gave up.
    await new Promise(r => setTimeout(r, 2000));
    after = await list();
    expect(after.length - before).toBeLessThanOrEqual(1);
    const outcomes = [];
    for (const scan of after) {
      const detail = await (await ctx.get(project.security + '/scans/' + scan.id)).json();
      expect(detail.findings).toHaveLength(10_000);
      const review = await (await ctx.get(project.security + '/scans/' + scan.id + '/review-status')).json();
      expect(review).toMatchObject({ total: 10_000, truncated: false });
      outcomes.push({ status: scan.status, count: scan.count, rows: detail.findings.length });
    }
    writeFileSync(info.outputPath('interrupted.json'), JSON.stringify({ client: aborted, added: after.length - before, outcomes }, null, 2));
  } finally {
    await ctx.dispose();
  }
});

test('I14 paging boundary in Compare: 30 one-sided rows fit one page, the 31st gets an explicit second page', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Compare paging ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 31);
    await saveReport(ctx, project, report(30));
    const empty = { version: '2.1.0', runs: [{ tool: { driver: { name: 'fixture' } }, results: [] }] };
    const emptyFile = { name: 'empty.sarif', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(empty)) };
    const sent: string[] = [];
    page.on('request', req => { if (req.method() !== 'GET' && req.url().includes('/security/')) sent.push(req.url()); });
    const compare = async () => {
      await page.getByRole('button', { name: 'Security', exact: true }).click();
      await expect(page.getByTestId('security-finding-group').first()).toBeVisible({ timeout: 20_000 });
      await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
      await page.getByText('Compare with SARIF…', { exact: true }).click();
      const modal = page.getByRole('dialog', { name: 'Compare reports' });
      await modal.getByLabel('Report file').setInputFiles(emptyFile);
      return modal;
    };
    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    let modal = await compare();
    await expect(modal).toContainText('30 saved · 0 in file');
    await modal.getByRole('button', { name: 'Saved only (30)' }).click();
    const items = modal.getByRole('list', { name: 'Report differences' }).getByRole('listitem');
    await expect(items).toHaveCount(30);
    await expect(modal.getByRole('button', { name: 'Next', exact: true })).toHaveCount(0);
    await taskEvidence(page, 'compare-30');
    await page.keyboard.press('Escape');
    await expect(modal).toBeHidden();

    // One more saved row: the boundary is explicit.
    await saveReport(ctx, project, report(31));
    await page.reload();
    await openReviewProject(page, ctx, base, project, name);
    modal = await compare();
    await expect(modal).toContainText('31 saved · 0 in file');
    await modal.getByRole('button', { name: 'Saved only (31)' }).click();
    await expect(modal).toContainText('1–30 of 31');
    await expect(items).toHaveCount(30);
    const next = modal.getByRole('button', { name: 'Next', exact: true });
    const prev = modal.getByRole('button', { name: 'Previous', exact: true });
    await expect(prev).toBeDisabled();
    await next.click();
    await expect(modal).toContainText('31–31 of 31');
    await expect(items).toHaveCount(1);
    await expect(next).toBeDisabled();
    await taskEvidence(page, 'compare-31-page2', true);
    await prev.click();
    await expect(modal).toContainText('1–30 of 31');
    await page.keyboard.press('Escape');
    expect(sent).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});
