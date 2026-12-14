// Scoped runtime evidence (E4) in a saved investigation, on the isolated
// daemon with synthetic cues only (no cluster, cloud account or container
// runtime is contacted): the pin refuses production, evidence from another
// connection is refused, cue mismatches are explained, changing the pinned
// connection marks earlier evidence stale, and the handoff carries the cues.
import { expect, test, type Page } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport } from './helpers';
import { wfApi, type WfApi } from './workflowsFixture';

test.use({ serviceWorkers: 'block' });
test.setTimeout(90_000);
let api: WfApi | undefined;
test.afterEach(async () => { await api?.ctx.dispose(); api = undefined; });

async function openInvestigations(page: Page) {
  await page.evaluate(() => { location.hash = '#/workflows/all'; });
  const modal = page.getByTestId('wf-new-workflow');
  await expect(async () => {
    if (!await modal.isVisible()) await page.getByRole('button', { name: 'New workflow', exact: true }).first().click({ timeout: 2000 });
    await expect(modal).toBeVisible({ timeout: 2000 });
  }).toPass({ timeout: 20_000 });
  await page.getByTestId('wf-inv-open').click();
  await expect(page.getByTestId('wf-inv')).toBeVisible();
}

// The one status line never covers the form or the footer actions, and no
// toast is raised over them.
async function feedbackClear(page: Page) {
  const notice = page.getByTestId('wf-inv-notice');
  await expectFullyInViewport(page, notice);
  await expect(page.locator('.toast')).toHaveCount(0);
  const box = (await notice.boundingBox())!;
  for (const id of ['wf-inv-handoff', 'wf-inv-add-evidence', 'wf-inv-scope']) {
    const other = page.getByTestId(id).first();
    if (!await other.isVisible()) continue;
    const o = (await other.boundingBox())!;
    const overlap = box.x < o.x + o.width && o.x < box.x + box.width && box.y < o.y + o.height && o.y < box.y + box.height;
    expect(overlap, 'status line overlaps ' + id).toBe(false);
  }
}

async function openDetails(page: Page, testid: string) {
  const box = page.getByTestId(testid);
  if (!await box.evaluate((el) => (el as HTMLDetailsElement).open)) await box.locator(':scope > summary').click();
}

// Fixed, valid times: never "now", so a minute rollover cannot change a notice.
const FROM = '2026-03-10T00:00', TO = '2026-03-10T18:00', AT = '2026-03-10T12:00';

async function addK8s(page: Page, source: string, cues: Record<string, string>, mode: 'observation' | 'live' = 'observation', at = AT) {
  await openDetails(page, 'wf-inv-add-evidence');
  await page.getByTestId('wf-inv-add-evidence').getByLabel('Kind').first().selectOption('k8s');
  await page.getByTestId('wf-inv-ev-mode').selectOption(mode);
  await page.getByTestId('wf-inv-ev-source').fill(source);
  await page.getByTestId('wf-inv-ev-at').fill(at);
  if (mode === 'observation') await page.getByTestId('wf-inv-ev-excerpt').fill('HTTP 500 from ' + source);
  else await page.getByTestId('wf-inv-ev-route').fill('kubernetes');
  await openDetails(page, 'wf-inv-ev-scope');
  for (const [k, v] of Object.entries(cues)) await page.getByTestId('wf-inv-ev-' + k).fill(v);
  await page.getByTestId('wf-inv-ev-add').click();
}

test('runtime scope: pin refuses prod, other connections refused, mismatches explained, change marks stale', async ({ page }) => {
  api = await wfApi('Runtime scope');
  await taskTheme(page);
  await page.addInitScript((w) => {
    try {
      if (!sessionStorage.getItem('e2e-ws-set')) { localStorage.setItem('otto_workspace', w); sessionStorage.setItem('e2e-ws-set', '1'); }
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    } catch { /* sandboxed frame */ }
  }, api.ws);
  const outward: string[] = [];
  page.on('request', (r) => { const p = new URL(r.url()).pathname; if (/\/(k8s|aws|containers|api-client)\//.test(p)) outward.push(r.method() + ' ' + p); });
  await page.goto('/#/workflows');
  await openInvestigations(page);
  await page.getByTestId('wf-inv-question').fill('Why is payments-api returning 500?');
  await page.getByTestId('wf-inv-env').selectOption('staging');
  await page.getByTestId('wf-inv').getByLabel('From', { exact: true }).fill(FROM);
  await page.getByTestId('wf-inv').getByLabel('To', { exact: true }).fill(TO);
  await page.getByTestId('wf-inv-create').click();

  // A staging investigation cannot be switched to a production connection.
  await page.getByTestId('wf-inv-conn-change').click();
  await page.getByTestId('wf-inv-conn-name').fill('prod-eks');
  await page.getByTestId('wf-inv-conn-env').selectOption('prod');
  await page.getByTestId('wf-inv-conn-pin').click();
  await expect(page.getByTestId('wf-inv-conn-error')).toContainText('prod-eks is prod; this investigation is staging. It was not switched');
  await expect(page.getByTestId('wf-inv-conn')).toHaveCount(0);
  await page.getByTestId('wf-inv-conn-name').fill('staging-eks');
  await page.getByTestId('wf-inv-conn-env').selectOption('staging');
  await page.getByTestId('wf-inv-conn-account').fill('111111111111');
  await page.getByTestId('wf-inv-conn-region').fill('eu-west-1');
  await page.getByTestId('wf-inv-conn-cluster').fill('staging-eks');
  await page.getByTestId('wf-inv-conn-namespace').fill('payments');
  await page.getByTestId('wf-inv-conn-pin').click();
  await expect(page.getByTestId('wf-inv-conn')).toHaveText('staging-eks');

  // Cues default from the pin and are kept with the evidence.
  await addK8s(page, 'payments-api pod logs', { deployment: 'payments-api', revision: 'r42' });
  await expect(page.getByTestId('wf-inv-cues').first()).toHaveText('via staging-eks · account 111111111111 · region eu-west-1 · cluster staging-eks · namespace payments · deployment payments-api · revision r42');
  // Evidence from another connection is refused.
  await addK8s(page, 'prod pod logs', { connection: 'prod-eks', cluster: 'prod-eks' });
  await expect(page.getByTestId('wf-inv-ev-error')).toContainText('came from connection prod-eks; the investigation is pinned to staging-eks');
  await expect(page.getByTestId('wf-inv-evidence')).not.toContainText('prod pod logs');
  // Same connection, different cluster and no revision: added, kept apart, explained.
  await addK8s(page, 'payments-worker events', { connection: 'staging-eks', cluster: 'staging-eks-b', deployment: 'payments-worker', revision: '' }, 'live');
  const joins = page.getByTestId('wf-inv-joins');
  await expect(joins).toContainText('Evidence spans 2 clusters (staging-eks: 1, staging-eks-b: 1) — they are not joined.');
  await expect(joins).toContainText('1 item names a deployment without a revision');
  const notice = page.getByTestId('wf-inv-notice');
  await expect(notice).toHaveText(/^Added “payments-worker events”\. Kept apart: Its cluster is staging-eks-b, not staging-eks/);
  await feedbackClear(page);
  await taskEvidence(page, 'runtime-scope', true);

  // Changing the pinned connection invalidates what was gathered under the old one.
  await page.getByTestId('wf-inv-conn-change').click();
  await page.getByTestId('wf-inv-conn-name').fill('staging-eks-2');
  await page.getByTestId('wf-inv-conn-cluster').fill('staging-eks-2');
  await page.getByTestId('wf-inv-conn-pin').click();
  // Two actions back to back (pin change, then an add) on a phone: one line,
  // the latest result only, nothing stacked over the form or Prepare handoff.
  await page.setViewportSize({ width: 390, height: 844 });
  await addK8s(page, 'payments-api restart log', {});
  await expect(notice).toHaveText('Added “payments-api restart log”.');
  await expect(page.getByTestId('wf-inv')).not.toContainText('now marked stale.');
  await feedbackClear(page);
  // Minute boundary: the To minute itself is inside the range, the next minute is not.
  await addK8s(page, 'boundary at To', {}, 'observation', TO);
  await expect(notice).toHaveText('Added “boundary at To”.');
  await addK8s(page, 'boundary one minute late', {}, 'observation', '2026-03-10T18:01');
  await expect(notice).toHaveText('Added “boundary one minute late”. It is outside the time range and marked so.');
  await expect(page.getByTestId('wf-inv-evidence').getByText('outside the time range')).toHaveCount(1);
  await feedbackClear(page);
  await page.getByTestId('wf-inv-handoff').scrollIntoViewIfNeeded();
  await feedbackClear(page);
  await page.setViewportSize({ width: 1280, height: 800 });
  await expect(page.getByTestId('wf-inv-conn')).toHaveText('staging-eks-2');
  await expect(page.getByTestId('wf-inv-stale')).toHaveCount(2);
  await expect(page.locator('[data-mode="live"]').getByRole('button', { name: 'Open live' })).toBeDisabled();
  await expect(joins).toContainText('2 items were gathered under a previous connection (staging-eks) — treat as stale.');
  await taskEvidence(page, 'runtime-scope-stale', true);

  // Survives a reload; the handoff carries the cues and the stale marks.
  await page.reload();
  await openInvestigations(page);
  await page.getByTestId('wf-inv-list').getByRole('button', { name: /payments-api returning 500/ }).click();
  await expect(page.getByTestId('wf-inv-conn')).toHaveText('staging-eks-2');
  await expect(page.getByTestId('wf-inv-stale')).toHaveCount(2);
  await page.getByTestId('wf-inv-handoff').click();
  const preview = page.getByTestId('wf-inv-preview');
  await expect(preview).toContainText('Pinned to staging-eks-2 (staging)');
  await expect(preview).toContainText('stale: from previous connection staging-eks');
  await expect(preview).toContainText('revision r42');
  await page.getByTestId('wf-inv-handoff-cancel').click();
  expect(outward).toEqual([]);
});

test('an untouched "To" means the minute of creation: evidence added after a minute rollover is inside the range', async ({ page }) => {
  api = await wfApi('Runtime scope clock');
  await taskTheme(page);
  await page.clock.install({ time: new Date('2026-03-10T10:05:50') });
  await page.addInitScript((w) => {
    try {
      if (!sessionStorage.getItem('e2e-ws-set')) { localStorage.setItem('otto_workspace', w); sessionStorage.setItem('e2e-ws-set', '1'); }
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    } catch { /* sandboxed frame */ }
  }, api.ws);
  await page.goto('/#/workflows');
  await openInvestigations(page);
  await page.getByTestId('wf-inv-question').fill('Minute boundary');
  // The dialog opened at 10:05; the investigation is created at 10:06.
  await page.clock.fastForward('00:20');
  await page.getByTestId('wf-inv-create').click();
  await openDetails(page, 'wf-inv-add-evidence');
  await page.getByTestId('wf-inv-ev-source').fill('right after creation');
  await page.getByTestId('wf-inv-ev-excerpt').fill('Synthetic.');
  await expect(page.getByTestId('wf-inv-ev-at')).toHaveValue('2026-03-10T10:06');
  await page.getByTestId('wf-inv-ev-add').click();
  const notice = page.getByTestId('wf-inv-notice');
  await expect(notice).toHaveText('Added “right after creation”.');
  await expect(page.getByTestId('wf-inv-evidence')).not.toContainText('outside the time range');
  await feedbackClear(page);
});
