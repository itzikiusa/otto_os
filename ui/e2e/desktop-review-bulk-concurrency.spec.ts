// R6: bulk decisions under concurrency on the isolated daemon with synthetic
// saved rows. Two reviewers race, a lost reply is retried, stale members are
// refused whole, and the UI keeps hidden severities and off-page rows straight
// when the page reloads during a submission.
import { expect, test, type APIRequestContext } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject, within } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

const rule = (i: number) => 'sample-' + String(i + 1).padStart(5, '0');

async function events(ctx: APIRequestContext, saved: string, fingerprint: string) {
  const res = await ctx.get(saved + '/review-history?fingerprint=' + encodeURIComponent(fingerprint));
  await expect(res).toBeOK();
  return (await res.json()).events as { decision: { state: string; reason?: string } }[];
}

test('two reviewers race on overlapping selections: one whole write wins, the other changes nothing, a retry adds no event', async ({}, info) => {
  const { ctx, base } = await apiCtx();
  const second = await apiCtx();
  try {
    const project = await createProject(ctx, base, 'Bulk race ' + info.project.name + ' ' + info.repeatEachIndex, 12);
    const { saved, security, scanId } = await saveReport(ctx, project, report(12));
    const findings: { fingerprint: string; rule: string }[] = (await (await ctx.get(saved)).json()).findings;
    const fp = (i: number) => findings.find((f) => f.rule === rule(i))!.fingerprint;
    const dismiss = (c: APIRequestContext, ids: string[], reason: string) =>
      c.post(security + '/manage', { data: { action: 'dismiss_findings', scan_id: scanId, fingerprints: ids, reason } });
    const counts = async () => (await (await ctx.get(saved + '/review-status')).json());

    const a = [0, 1, 2, 3, 4, 5, 6].map(fp);
    const b = [4, 5, 6, 7, 8, 9].map(fp);
    // Alternate which request leaves first so either reviewer can win.
    const sendA = () => dismiss(ctx, a, 'Reviewer A');
    const sendB = () => dismiss(second.ctx, b, 'Reviewer B');
    const [ra, rb] = info.repeatEachIndex % 2
      ? await Promise.all([sendB(), sendA()]).then(([y, x]) => [x, y])
      : await Promise.all([sendA(), sendB()]);
    const outcome = [ra.status(), rb.status()];
    expect([...outcome].sort()).toEqual([200, 409]);
    const [won, winner] = ra.ok() ? [a, 'Reviewer A'] : [b, 'Reviewer B'];
    const lost = ra.ok() ? b : a;
    expect((ra.ok() ? rb : ra).status()).toBe(409);
    expect(await (ra.ok() ? rb : ra).text()).toContain('already reviewed');
    expect(await counts()).toMatchObject({ total: 12, open: 12 - won.length, not_relevant: won.length });
    for (const id of lost.filter((id) => !won.includes(id))) expect(await events(ctx, saved, id)).toHaveLength(0);
    for (const id of won) {
      const log = await events(ctx, saved, id);
      expect(log).toHaveLength(1);
      expect(log[0].decision.reason).toBe(winner);
    }

    // The winner's reply was "lost": the identical retry is refused and adds nothing.
    const retry = await dismiss(ctx, won, winner);
    expect(retry.status()).toBe(409);
    for (const id of won) expect(await events(ctx, saved, id)).toHaveLength(1);

    // Stale or malformed members leave valid members untouched.
    const open = findings.map((f) => f.fingerprint).filter((id) => !won.includes(id));
    const [x, y] = open;
    await expect(await ctx.post(security + '/manage', { data: { action: 'review_finding', scan_id: scanId, fingerprint: y,
      decision: { state: 'in_progress', repo_id: 'local-fixture', number: 6 } } })).toBeOK();
    const refused = {
      linkedMember: (await dismiss(ctx, [x, y], 'Mixed')).status(),
      unknownMember: (await dismiss(ctx, [x, 'missing'], 'Mixed')).status(),
      repeatedMember: (await dismiss(ctx, [x, x], 'Twice')).status(),
      emptyReason: (await dismiss(ctx, [x], '  ')).status(),
    };
    expect(refused).toEqual({ linkedMember: 409, unknownMember: 409, repeatedMember: 409, emptyReason: 400 });
    expect(await events(ctx, saved, x)).toHaveLength(0);
    expect(await counts()).toMatchObject({ open: 12 - won.length - 1, in_progress: 1, not_relevant: won.length });
    await expect(await dismiss(ctx, [x], 'Single')).toBeOK();
    expect(await events(ctx, saved, x)).toHaveLength(1);
    writeFileSync(info.outputPath('race.json'), JSON.stringify({ outcome, winner, won: won.length, refused }, null, 2));
  } finally {
    await ctx.dispose();
    await second.ctx.dispose();
  }
});

test('hidden severities and off-page rows: the confirmed batch is written once even if the page reloads mid-submit', async ({ page }, info) => {
  test.setTimeout(150_000);
  const { ctx, base } = await apiCtx();
  try {
    const SIZE = 330;
    const name = 'Bulk reload ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, SIZE);
    const sarif = report(SIZE);
    // Every third row is a note (Low); the rest are warnings.
    sarif.runs[0].results.forEach((r, i) => { if (i % 3 === 2) r.level = 'note'; });
    const low = sarif.runs[0].results.filter((r) => r.level === 'note').length;
    const { saved } = await saveReport(ctx, project, sarif);
    const findings: { fingerprint: string; rule: string; severity: string }[] = (await (await ctx.get(saved)).json()).findings;
    const lowIds = new Set(findings.filter((f) => Number(f.rule.slice(7)) % 3 === 0).map((f) => f.fingerprint));
    expect(lowIds.size).toBe(low);

    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups).toHaveCount(100, { timeout: 30_000 });
    await groups.first().getByRole('checkbox').check();
    await panel.getByRole('button', { name: 'Select all matching' }).click();
    await expect(panel).toContainText(SIZE + ' findings selected · ' + (SIZE - 100) + ' outside displayed groups');

    // Hiding a severity drops its rows from the selection (they are not written).
    await panel.getByRole('button', { name: /^Filters/ }).click();
    await page.getByRole('checkbox', { name: 'Hide Low' }).check();
    const kept = SIZE - low;
    await expect(panel).toContainText(new RegExp(kept + ' findings selected'));
    await panel.getByRole('button', { name: 'Suppress selected (' + kept + ')' }).click();
    const dialog = page.getByRole('dialog');
    await dialog.getByRole('textbox').fill('Reviewed in bulk');
    await taskEvidence(page, 'bulk-confirm', true);

    // The write commits, then the page reloads before the reply arrives.
    const sent: string[][] = [];
    let release!: () => void;
    const held = new Promise<void>((r) => { release = r; });
    await page.route('**/security/manage', async (route) => {
      const command = route.request().postDataJSON();
      if (command.action !== 'dismiss_findings') return route.continue();
      sent.push(command.fingerprints);
      const reply = await route.fetch();
      expect(reply.status()).toBe(200);
      release();
      await new Promise((r) => setTimeout(r, 3000));
      await route.fulfill({ response: reply }).catch(() => undefined);
    });
    await dialog.getByRole('button', { name: 'Suppress', exact: true }).click();
    await within(held, 20_000, 'the confirmed dismiss_findings never reached the daemon');
    await page.reload();
    await expect(panel).toContainText(kept + ' not relevant', { timeout: 30_000 });

    expect(sent).toHaveLength(1);
    expect(new Set(sent[0]).size).toBe(kept);
    expect(sent[0].some((id) => lowIds.has(id))).toBe(false);
    const status = await (await ctx.get(saved + '/review-status')).json();
    expect(status).toMatchObject({ total: SIZE, open: low, not_relevant: kept, in_progress: 0 });
    // The reloaded page lists only the Low rows and resubmits nothing.
    await expect.poll(() => sent.length, { timeout: 3000 }).toBe(1);
    await taskEvidence(page, 'after-reload');
    for (const id of [...lowIds].slice(0, 3)) expect(await events(ctx, saved, id)).toHaveLength(0);
    writeFileSync(info.outputPath('reload.json'), JSON.stringify({ size: SIZE, low, kept, sent: sent.length, status }, null, 2));
  } finally {
    await ctx.dispose();
  }
});
