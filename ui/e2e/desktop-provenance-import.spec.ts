import { test, expect } from '@playwright/test';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { openReviewProject } from './reviewProject';
import { createProject, saveReport } from './securityReviewFixture';
import { apiCtx } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

// I12: offline provenance through the local importer and the in-app comparison.
// Only the stored lint SARIF files are used, with synthetic provenance added in
// memory. Nothing leaves the isolated daemon; the compared file stays in the page.
test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const lint = (name: string) => join('..', 'examples', 'security-review', 'lint', name);
const sarif = (name: string) => JSON.parse(readFileSync(lint(name), 'utf8'));
const revision = createHash('sha256').update(readFileSync(lint('labels.ts'))).digest('hex');
const other = createHash('sha256').update('different synthetic revision').digest('hex');
const SECRET = 's3cr3t-token';
const provenance = (revisionId: string) => [{ repositoryUri: `https://user:${SECRET}@example.invalid/private.git`, revisionId }];
const withProvenance = (doc: any, prov: unknown) => { const d = structuredClone(doc); for (const run of d.runs) run.versionControlProvenance = prov; return d; };

test('I12 comparison retains partial provenance and refuses a conflicting revision even without the repository', async ({ page }, info) => {
  await taskTheme(page);
  const errors: string[] = [];
  const sent: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const { ctx, base } = await apiCtx();
  try {
    const name = `I12 provenance ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    const project = await createProject(ctx, base, name, 8);
    writeFileSync(join(project.root, 'labels.ts'), readFileSync(lint('labels.ts')));

    // Different revisions are valid independent history entries. Never treat them
    // as a matched pair. The address with user information is deliberately omitted.
    const first = await saveReport(ctx, project, withProvenance(sarif('lint-8.69.0.sarif'), provenance(revision)));
    expect(first.counts).toMatchObject({ received: 7, saved: 7 });
    const exported = await (await ctx.get(`${first.saved}/sarif`)).json();
    const exportedText = JSON.stringify(exported);
    expect(exported.runs[0].versionControlProvenance ?? null).toBeNull();
    expect(exported.runs[0].properties.ottoReportedSource).toEqual({
      revisionSha256: createHash('sha256').update(revision).digest('hex'),
    });
    expect(exportedText).not.toContain(revision);
    expect(exportedText).not.toContain(SECRET);
    expect(exportedText).not.toContain('example.invalid');
    const detail = await (await ctx.get(first.saved)).json();
    expect(JSON.stringify(detail)).not.toContain(SECRET);
    const conflicting = await ctx.post(`${project.security}/manage`, { data: { action: 'import_sarif', sarif: withProvenance(sarif('lint-8.69.0.sarif'), provenance(other)) } });
    const conflictStatus = conflicting.status();

    // 2) Comparison in the app, against the first saved report (newest is the conflicting import if it was saved).
    await openReviewProject(page, ctx, base, project, name);
    page.on('request', (req) => { if (req.method() !== 'GET' && req.url().includes('/security')) sent.push(req.method() + ' ' + req.url()); });
    page.on('request', (req) => { if (req.postData()?.includes(SECRET)) sent.push('secret in ' + req.url()); });
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
    await expect(picker).toBeVisible();
    await picker.selectOption(first.scanId);
    await expect(panel.getByTestId('security-finding-group').first()).toBeVisible();
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByText('Compare with SARIF…', { exact: true }).click();
    const modal = page.getByRole('dialog', { name: 'Compare reports' });
    const input = modal.getByLabel('Report file');
    const file = (label: string, doc: unknown) => ({ name: label + '.sarif', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(doc)) });

    // The file reports both fields. The saved version has only the revision digest.
    await input.setInputFiles(file('reported', withProvenance(sarif('lint-8.75.0.sarif'), provenance(revision))));
    await expect(modal).toContainText('7 saved · 5 in file');
    await expect(modal).toContainText('Revision unverified');
    await expect(modal).not.toContainText(SECRET);
    await expect(modal).toContainText('Saved report · Repository missing');
    await expect(modal).toContainText('Local file · Repository and revision reported');
    await taskEvidence(page, 'i12-compare-unverified', true);

    await input.setInputFiles(file('different-revision', withProvenance(sarif('lint-8.75.0.sarif'), provenance(other))));
    await expect(modal).toContainText('Repository, revision or root information conflicts');
    await expect(modal).not.toContainText('7 saved');
    await taskEvidence(page, 'i12-saved-revision-conflict', true);

    // b) The file's own runs disagree on the revision: refused, no counts.
    const split = withProvenance(sarif('lint-8.75.0.sarif'), provenance(revision));
    split.runs.push({ ...structuredClone(split.runs[0]), versionControlProvenance: provenance(other) });
    await input.setInputFiles(file('split', split));
    await expect(modal).toContainText('Repository, revision or root information conflicts. Choose reports for the same checkout.');
    await expect(modal).not.toContainText('in file');
    await taskEvidence(page, 'i12-compare-conflict', true);

    // c) An abbreviated revision is refused rather than treated as missing.
    await input.setInputFiles(file('short', withProvenance(sarif('lint-8.75.0.sarif'), provenance(revision.slice(0, 12)))));
    await expect(modal).toContainText('Repository, revision or root information conflicts');

    // d) Two provenance records in one run are refused.
    await input.setInputFiles(file('double', withProvenance(sarif('lint-8.75.0.sarif'), [...provenance(revision), ...provenance(other)])));
    await expect(modal).toContainText('Repository, revision or root information conflicts');

    // e) No identity at all: compared, flagged unverified.
    await input.setInputFiles(lint('lint-8.75.0.sarif'));
    await expect(modal).toContainText('7 saved · 5 in file');
    await expect(modal).toContainText('Revision unverified');

    writeFileSync(info.outputPath('i12-importer.json'), JSON.stringify({ conflictingImportStatus: conflictStatus, revisionDigestRetained: true, repositoryOmitted: true }, null, 2));
    expect(conflictStatus, 'independent history entries can cover different revisions').toBe(200);
    expect(sent).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});

test('saved lint source survives reimport and independently matches only the original repository', async ({ page }) => {
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Lint source ' + crypto.randomUUID().slice(0, 10);
    const project = await createProject(ctx, base, name, 8);
    writeFileSync(join(project.root, 'labels.ts'), readFileSync(lint('labels.ts')));
    const repository = 'https://example.invalid/fixtures/labels';
    const doc = (repo: string, rev: string) =>
      withProvenance(sarif('lint-8.69.0.sarif'), [{ repositoryUri: repo, revisionId: rev }]);
    // Two original runs with different column semantics. Their positions
    // must retain the original units even when the exporter combines them.
    const mixed = doc(repository, revision);
    const second = structuredClone(mixed.runs[0]);
    second.results = mixed.runs[0].results.splice(3);
    second.columnKind = 'unicodeCodePoints';
    mixed.runs.push(second);
    const multi = await saveReport(ctx, project, mixed);
    const first = await saveReport(ctx, project, doc(repository, revision.toUpperCase()));
    const read = async (saved: string) => {
      const response = await ctx.get(saved + '/sarif');
      await expect(response).toBeOK();
      return response.json();
    };
    const combined = await read(multi.saved);
    const combinedAgain = await saveReport(ctx, project, combined);
    for (const copy of [combined, await read(combinedAgain.saved)]) {
      const origins = copy.runs[0].results.map(({ properties }: { properties: { ottoSourceRunIndex: number; ottoColumnKind: string } }) =>
        [properties.ottoSourceRunIndex, properties.ottoColumnKind].join('/')).sort();
      expect(origins).toEqual([...Array(3).fill('0/utf16CodeUnits'), ...Array(4).fill('1/unicodeCodePoints')]);
    }
    const original = await read(first.saved);
    const again = await saveReport(ctx, project, original);
    const exported = await read(again.saved);
    for (const record of [original, exported]) {
      expect(record.runs[0].properties.ottoReportedSource).toEqual({
        repositorySha256: createHash('sha256').update(repository).digest('hex'),
        revisionSha256: createHash('sha256').update(revision).digest('hex'),
      });
      expect(JSON.stringify(record)).not.toContain(repository);
      expect(JSON.stringify(record)).not.toContain(revision);
    }
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByRole('combobox', { name: 'Report', exact: true }).selectOption(again.scanId);
    await expect(panel.getByTestId('security-finding-group').first()).toBeVisible();
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByText('Compare with SARIF…', { exact: true }).click();
    const modal = page.getByRole('dialog', { name: 'Compare reports' });
    const choose = (repo: string) => modal.getByLabel('Report file').setInputFiles({
      name: 'candidate.sarif', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(doc(repo, revision))),
    });
    await choose(repository);
    await expect(modal).toContainText('Both reports list the same repository and revision');
    await expect(modal.getByRole('button', { name: 'Matched (7)', exact: true })).toHaveAttribute('aria-pressed', 'true');
    await expect(modal).not.toContainText('Revision unverified');
    await expect(modal).not.toContainText(repository);
    await taskEvidence(page, 'i12-source-agreement', true);
    await choose(repository + '-other');
    await expect(modal).toContainText('Repository, revision or root information conflicts');
    await expect(modal).not.toContainText('7 saved');
    await taskEvidence(page, 'i12-repository-conflict');
  } finally { await ctx.dispose(); }
});
