// I6: opening, editing and abandoning a suggested fix is inert. The fixture
// root is a throwaway git repository with a modified and an untracked file;
// a follow-up draft and an agent draft are opened, edited and abandoned, and
// the files, git state, review state and daemon stay exactly as they were.
// No forge, Jira, agent or remote is contacted.
import { expect, test } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

// Daemon writes that would mean a suggestion changed something.
const WRITES = /\/security\/manage|\/issues|\/jira|\/git\/|\/prs?\b|\/sessions|\/threads|\/runtime-sessions|\/ide\/fs\/(write|save|rename|delete|create)|\/ide\/files/;

test('opening, editing and abandoning a suggested fix changes no file, git state, review state or remote', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Fix drafts ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 3);
    const git = (...args: string[]) => execFileSync('git', ['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.invalid', '-c', 'commit.gpgsign=false', ...args], { cwd: project.root, encoding: 'utf8' });
    git('init', '-q', '-b', 'main');
    git('add', 'sample.txt');
    git('commit', '-q', '-m', 'fixture');
    // Work in progress that a suggestion must never touch.
    writeFileSync(join(project.root, 'sample.txt'), readFileSync(join(project.root, 'sample.txt'), 'utf8') + 'local edit\n');
    writeFileSync(join(project.root, 'notes.txt'), 'untracked\n');
    const snapshot = () => ({
      status: git('status', '--porcelain=v1'),
      head: git('rev-parse', 'HEAD').trim(),
      branches: git('branch', '--list').trim(),
      sample: createHash('sha256').update(readFileSync(join(project.root, 'sample.txt'))).digest('hex'),
      notes: readFileSync(join(project.root, 'notes.txt'), 'utf8'),
    });
    const before = snapshot();
    expect(before.status).toContain(' M sample.txt');
    expect(before.status).toContain('?? notes.txt');

    const { saved } = await saveReport(ctx, project, report(3));
    const review = async () => ({
      status: await (await ctx.get(saved + '/review-status')).json(),
      history: (await (await ctx.get(saved + '/review-history?fingerprint=' + encodeURIComponent(
        (await (await ctx.get(saved)).json()).findings[0].fingerprint))).json()).events,
    });
    const reviewBefore = await review();

    const pageErrors: string[] = [];
    page.on('pageerror', (e) => pageErrors.push(e.message.slice(0, 200)));
    page.on('console', (m) => { if (m.type() === 'error') pageErrors.push('console: ' + m.text().slice(0, 200)); });
    const writes: string[] = [];
    page.on('request', (r) => {
      const url = new URL(r.url());
      if (r.method() !== 'GET' && url.pathname.startsWith('/api/') && WRITES.test(url.pathname)) writes.push(r.method() + ' ' + url.pathname);
      if (!['127.0.0.1', 'localhost', '::1', '[::1]'].includes(url.hostname) && url.protocol.startsWith('http')) writes.push('external ' + url.host);
    });

    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name).catch((e) => { throw new Error(String(e) + '\npage errors: ' + JSON.stringify(pageErrors)); });
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const panel = page.getByTestId('ide-security-page');
    const group = panel.getByTestId('security-finding-group').filter({ hasText: 'sample-00001' });
    await expect(group).toContainText('Review needed');
    await expect(group).not.toContainText('Fix available');
    await group.getByRole('button', { name: 'Show details' }).first().click({ timeout: 15_000 });
    // Recorded guidance, an upgrade and the unsent agent draft are kept apart.
    const suggestion = group.getByRole('region', { name: 'Suggested fix' });
    await expect(suggestion).toContainText('Guidance Review the rule guidance.');
    await expect(suggestion).not.toContainText('Upgrade');
    const beforeActing = suggestion.getByRole('button', { name: 'Before acting' });
    await expect(beforeActing).toHaveAttribute('aria-expanded', 'false');
    await beforeActing.click({ timeout: 10_000 });
    await expect(beforeActing).toHaveAttribute('aria-expanded', 'true');
    await expect(suggestion).toContainText('Otto has not checked or applied it.');
    for (const unknown of ['Reachability was not assessed.', 'No change has been proposed yet: no branch, diff or author.', 'No test evidence is recorded.'])
      await expect(suggestion).toContainText(unknown);
    await expect(suggestion).toContainText('Nothing is sent until you press Send');
    await taskEvidence(page, 'suggestion-kinds', true);

    // 1) Follow-up draft: sanitized, editable, and abandoned with a confirmation.
    await group.getByRole('button', { name: 'Follow up…' }).click({ timeout: 15_000 });
    const draft = page.getByRole('dialog', { name: 'Follow up on finding' });
    await expect(draft).toBeVisible();
    const title = draft.getByLabel('Title');
    const description = draft.getByLabel('Description');
    await expect(title).toHaveValue('Review SAST finding');
    const text = await description.inputValue();
    expect(text).toContain('Finding ID · ');
    expect(text).toContain('Document the change and attach verification results before closing.');
    for (const leak of [project.root, 'sample.txt', 'Example for report review', 'local edit']) expect(text).not.toContain(leak);
    await draft.getByRole('button', { name: 'Prepare pull request' }).click({ timeout: 15_000 });
    // No forge connection for this folder: nothing to pick, nothing sent.
    await expect(draft).toContainText('Connect this exact folder to GitHub, GitLab or Bitbucket Cloud');
    await description.fill(text + '\n\nReviewer note that will be discarded');
    await taskEvidence(page, 'draft-edited', true);
    await page.keyboard.press('Escape');
    const confirm = page.getByRole('alertdialog').or(page.getByRole('dialog', { name: 'Discard unsaved changes?' }));
    await expect(confirm).toContainText('Changes in this dialog have not been saved.');
    await confirm.getByRole('button', { name: 'Discard' }).click({ timeout: 10_000 });
    await expect(draft).toBeHidden();

    // 2) Agent draft: only text in the composer; cleared, nothing sent.
    await group.getByRole('button', { name: 'Ask an agent to fix' }).click({ timeout: 15_000 });
    const composer = page.getByTestId('ide-agent-composer');
    await expect(composer).toHaveValue(/Review and propose a fix for sample-00001/, { timeout: 20_000 });
    await taskEvidence(page, 'agent-draft-not-sent');
    await composer.fill('');

    // Nothing changed anywhere.
    expect(writes).toEqual([]);
    expect(snapshot()).toEqual(before);
    expect(await review()).toEqual(reviewBefore);
    expect(reviewBefore.history).toEqual([]);
    writeFileSync(info.outputPath('inert.json'), JSON.stringify({ before, review: reviewBefore.status, writes }, null, 2));
  } finally {
    await ctx.dispose();
  }
});

test('an upgrade named by the report is shown apart from guidance and says what was not checked', async ({ page }, info) => {
  test.setTimeout(90_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Upgrade view ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 1);
    await saveReport(ctx, project, report(1));
    // Inert: the saved row is presented as a dependency finding in the page only.
    // The overview embeds the latest report; the detail route serves the rest.
    const asDependency = (node: unknown): void => {
      if (!node || typeof node !== 'object') return;
      if (Array.isArray(node)) { node.forEach(asDependency); return; }
      const obj = node as Record<string, unknown>;
      if (Array.isArray(obj.findings)) for (const f of obj.findings) Object.assign(f, { check: 'vulnerability', package_name: 'example-lib', installed_version: '1.0.0',
        fixed_version: '1.3.0', fix: 'Upgrade example-lib.', reachability: { state: 'dependency_only', steps: [], truncated: false } });
      Object.values(obj).forEach(asDependency);
    };
    await page.route(/\/ide\/projects\/[^/]+\/security(\/scans\/[^/?]+)?(\?.*)?$/, async (route) => {
      if (route.request().method() !== 'GET') return route.continue();
      const res = await route.fetch();
      const body = await res.json();
      asDependency(body);
      return route.fulfill({ response: res, json: body });
    });
    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const suggestion = page.getByTestId('ide-security-page').getByRole('region', { name: 'Suggested fix' });
    await expect(suggestion).toContainText('Guidance Upgrade example-lib.', { timeout: 20_000 });
    await expect(suggestion).toContainText('Upgrade example-lib 1.0.0 → 1.3.0');
    await suggestion.getByRole('button', { name: 'Before acting' }).click({ timeout: 10_000 });
    for (const text of ['The upgrade is named by the report. Nothing is installed or changed.', 'Whether 1.3.0 works with this project was not checked.',
      'No call path from the application was reported.', 'Agent draft: not sent.'])
      await expect(suggestion).toContainText(text);
    await taskEvidence(page, 'suggestion-upgrade', true);
  } finally {
    await ctx.dispose();
  }
});
