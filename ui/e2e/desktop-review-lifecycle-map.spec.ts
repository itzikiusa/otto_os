// R1: one saved report, one occurrence per review choice, every surface
// checked against docs/testing/review-decision-lifecycle.md. Synthetic rows
// on the isolated daemon; the linked PR is a local reference, never created.
import { expect, test, type APIRequestContext } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

type Choice = { name: string; review: 'open' | 'in_progress' | 'not_relevant' | 'false_positive'; outcome?: string; label?: string;
  decision?: Record<string, unknown>; deferred?: boolean };
// Row i + 1 of the fixture gets choices[i].
const choices: Choice[] = [
  { name: 'none', review: 'open' },
  { name: 'confirmed', review: 'open', outcome: 'confirmed', label: 'Confirmed', decision: { state: 'reopen' } },
  { name: 'linked PR', review: 'in_progress', decision: { state: 'in_progress', repo_id: 'local-fixture', number: 41 } },
  { name: 'deferred', review: 'not_relevant', outcome: 'deferred', decision: { state: 'not_relevant', reason: 'Revisit after the example release' }, deferred: true },
  { name: 'accepted risk', review: 'not_relevant', outcome: 'accepted_risk', label: 'Accepted risk', decision: { state: 'not_relevant', reason: 'Reviewed for the example project' } },
  { name: 'duplicate', review: 'not_relevant', outcome: 'duplicate', label: 'Duplicate', decision: { state: 'not_relevant', reason: 'Same as sample-00001' } },
  { name: 'ordinary dismissal', review: 'not_relevant', decision: { state: 'not_relevant', reason: 'Example text, not code' } },
  { name: 'explicit false positive', review: 'false_positive', decision: { state: 'not_relevant', reason: 'Producer misread the example', false_positive: true } },
  { name: 'legacy wording', review: 'not_relevant', decision: { state: 'not_relevant', reason: 'Looks like a false positive to me' } },
];
const REASONS = ['Revisit after', 'Reviewed for the example', 'Same as sample', 'Example text, not code', 'Producer misread', 'Looks like a false positive', 'local-fixture'];

async function latestEvent(ctx: APIRequestContext, saved: string, fingerprint: string): Promise<number> {
  const res = await ctx.get(saved + '/review-history?fingerprint=' + encodeURIComponent(fingerprint));
  await expect(res).toBeOK();
  return (await res.json()).latest_event ?? 0;
}

test('every occurrence has one primary state on every surface; only the explicit false positive counts as one', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Decision map ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, choices.length);
    const { saved, security, scanId } = await saveReport(ctx, project, report(choices.length));
    const findings: { fingerprint: string; rule: string }[] = (await (await ctx.get(saved)).json()).findings;
    const fp = (i: number) => findings.find((f) => f.rule === 'sample-' + String(i + 1).padStart(5, '0'))!.fingerprint;
    const manage = (data: Record<string, unknown>) => ctx.post(security + '/manage', { data: { action: 'review_finding', scan_id: scanId, ...data } });
    const counts = async () => (await (await ctx.get(saved + '/review-status')).json());
    const until = new Date(Date.now() + 30 * 86_400_000).toISOString();

    // Contradictory requests are refused whole and change nothing.
    const before = await counts();
    const refused = [
      { fingerprint: fp(4), outcome: 'deferred', expected_event: 0, decision: { state: 'not_relevant', reason: 'No date' } },
      { fingerprint: fp(4), outcome: 'accepted_risk', expected_event: 0, decision: { state: 'not_relevant', reason: 'x', false_positive: true } },
      { fingerprint: fp(1), outcome: 'confirmed', expected_event: 0, decision: { state: 'not_relevant', reason: 'x' } },
      { fingerprint: fp(1), outcome: 'confirmed', decision: { state: 'reopen' }, expected_event: 7 },
    ];
    const statuses = [];
    for (const data of refused) statuses.push((await manage(data)).status());
    expect(statuses.every((s) => s >= 400 && s < 500), JSON.stringify(statuses)).toBe(true);
    expect(await counts()).toEqual(before);

    for (const [i, c] of choices.entries()) {
      if (!c.decision) continue;
      const res = await manage({
        fingerprint: fp(i), decision: c.decision, previous: null,
        ...(c.outcome ? { outcome: c.outcome, expected_event: await latestEvent(ctx, saved, fp(i)) } : {}),
        ...(c.deferred ? { expires_at: until } : {}),
      });
      expect(res.status(), c.name + ' ' + (await res.text())).toBeLessThan(300);
    }

    // Primary buckets partition the report; only the explicit one is a false positive.
    const expected = { total: 9, open: 2, in_progress: 1, not_relevant: 6, false_positives: 1, truncated: false };
    const status = await counts();
    expect(status).toMatchObject(expected);
    expect(status.open + status.in_progress + status.not_relevant).toBe(status.total);

    const json = await (await ctx.get(saved + '/report?format=json')).json();
    expect(json.summary.review).toEqual({ open: 2, in_progress: 1, not_relevant: 6, false_positives: 1 });
    expect(json.summary.total_findings).toBe(9);
    expect(Object.values<number>(json.summary.actionable_by_check).reduce((a, b) => a + b, 0)).toBe(2);
    const outcomes = Object.fromEntries(choices.flatMap((c, i) => c.outcome ? [[fp(i), c.outcome]] : []));
    expect(json.annotations.outcomes).toEqual(outcomes);

    const markdown = await (await ctx.get(saved + '/report?format=markdown')).text();
    expect(markdown).toContain('| In progress | 1 |');
    expect(markdown).toContain('| Actionable findings | 2 |');

    const sarif = await (await ctx.get(saved + '/sarif')).json();
    const rows = sarif.runs[0].results as { ruleId: string; properties: Record<string, string>; suppressions?: unknown[] }[];
    const map = choices.map((c, i) => {
      const row = rows.find((r) => r.ruleId === 'sample-' + String(i + 1).padStart(5, '0'))!;
      return { choice: c.name, review: row.properties.ottoReview, outcome: row.properties.ottoReviewOutcome ?? null, suppressed: !!row.suppressions?.length };
    });
    expect(map).toEqual(choices.map((c) => ({ choice: c.name, review: c.review, outcome: c.outcome ?? null,
      suppressed: c.review === 'not_relevant' || c.review === 'false_positive' })));

    // The CI summary carries counts only: no reasons, outcome labels or linked repository IDs.
    const ci = JSON.stringify(status);
    for (const text of [...REASONS, 'accepted_risk', 'duplicate', 'deferred', 'confirmed']) expect(ci).not.toContain(text);
    const file = info.outputPath('review-status.json');
    writeFileSync(file, ci);
    const gate = (max: number) => JSON.parse(execFileSync(process.execPath, ['scripts/security-review-status.mjs', '--max-open', String(max), file], { encoding: 'utf8' }).toString());
    expect(gate(2).status).toBe('passed');
    let failed = '';
    try { gate(1); } catch (e) { failed = String((e as { stdout?: string }).stdout ?? ''); }
    expect(JSON.parse(failed).status).toBe('policy_failed');

    // UI: two eligible rows by default; the labels appear with reviewed rows, and stay after reload.
    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups).toHaveCount(2);
    await expect(groups.filter({ hasText: 'sample-00001' })).toHaveCount(1);
    const expand = async (rule: string) => {
      const group = groups.filter({ hasText: rule });
      await group.getByRole('button', { name: 'Show details' }).first().click();
      return group;
    };
    await expect(await expand('sample-00002')).toContainText('Confirmed');
    await taskEvidence(page, 'default-list');
    await page.reload();
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expect(groups).toHaveCount(9);
    // Each row shows its own one label in its details.
    const shown: Record<string, string> = { 'confirmed': 'Confirmed', 'linked PR': 'In progress', 'deferred': 'Deferred', 'accepted risk': 'Accepted risk',
      'duplicate': 'Duplicate', 'ordinary dismissal': 'Not relevant', 'explicit false positive': 'False positive', 'legacy wording': 'Not relevant' };
    for (const [i, c] of choices.entries()) {
      if (!shown[c.name]) continue;
      const group = await expand('sample-' + String(i + 1).padStart(5, '0'));
      await expect(group.getByTestId('occurrence-status'), c.name).toHaveText(shown[c.name]);
      if (c.review !== 'open') await expect(group.locator('.resolution'), c.name).toHaveText(shown[c.name]);
      if (c.name === 'explicit false positive') {
        await expect(group.locator('.sec-suppressed-note')).toContainText('False positive');
        const before = page.viewportSize()!;
        for (const phone of [false, true]) {
          if (phone) await page.setViewportSize({ width: 390, height: 844 });
          const status = group.getByTestId('occurrence-status');
          await status.evaluate(el => el.scrollIntoView({ block: 'center', behavior: 'instant' }));
          await expect(status).toBeInViewport({ ratio: 1 });
          await expect(group.locator('.sec-suppressed-note')).toBeInViewport();
          await taskEvidence(page, phone ? 'explicit-false-positive-phone' : 'explicit-false-positive');
        }
        await page.setViewportSize(before);
      }
      if (c.name === 'legacy wording') await expect(group).not.toContainText('False positive');
    }
    await expect(panel.getByRole('button', { name: /In progress · PR #41/ })).toBeVisible();
    await taskEvidence(page, 'with-reviewed', true);
    writeFileSync(info.outputPath('lifecycle-map.json'), JSON.stringify({ status, sarif: map, outcomes: Object.values(outcomes), refused: statuses }, null, 2));
  } finally {
    await ctx.dispose();
  }
});
