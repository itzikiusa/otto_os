// Saved investigations (X5) and handoff (X6), local to one person and
// workspace on the isolated daemon: evidence only by explicit selection,
// another environment refused, observations / live links / hypotheses and
// missing links distinguishable after a reload, a restricted observer sees
// only permitted evidence, cancelling an outside share sends nothing, and
// another workspace never sees the investigation.
import { expect, test, type Page } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';
import { seedWorkspace } from './seed';
import { wfApi, type WfApi } from './workflowsFixture';

test.use({ serviceWorkers: 'block' });
test.setTimeout(90_000);

let api: WfApi | undefined;
test.afterEach(async () => { await api?.ctx.dispose(); api = undefined; });

const hash = (page: Page, h: string) => page.evaluate(x => { window.location.hash = x; }, h);

async function openDialog(page: Page) {
  await hash(page, '#/workflows/all');
  const modal = page.getByTestId('wf-new-workflow');
  await expect(async () => {
    if (!await modal.isVisible()) await page.getByRole('button', { name: 'New workflow', exact: true }).first().click({ timeout: 2000 });
    await expect(modal).toBeVisible({ timeout: 2000 });
  }).toPass({ timeout: 20_000 });
  await page.getByTestId('wf-inv-open').click();
  const dialog = page.getByTestId('wf-inv');
  await expect(dialog).toBeVisible();
  return dialog;
}

async function addObservation(page: Page, o: { source: string; env?: string; excerpt: string; restricted?: boolean; kind?: string }) {
  const form = page.getByTestId('wf-inv-add-evidence');
  if (!await form.evaluate(el => (el as HTMLDetailsElement).open)) await form.locator(':scope > summary').click();
  if (o.kind) await form.getByLabel('Kind').selectOption(o.kind);
  await page.getByTestId('wf-inv-ev-mode').selectOption('observation');
  await page.getByTestId('wf-inv-ev-env').selectOption(o.env ?? 'staging');
  await page.getByTestId('wf-inv-ev-source').fill(o.source);
  await page.getByTestId('wf-inv-ev-excerpt').fill(o.excerpt);
  await page.getByTestId('wf-inv-ev-restricted').setChecked(!!o.restricted);
  await page.getByTestId('wf-inv-ev-add').click();
}

test('investigation: explicit evidence, distinct kinds after reload, scoped handoff, cancel sends nothing', async ({ page }) => {
  api = await wfApi('Investigation');
  await taskTheme(page);
  await page.addInitScript(w => {
    try {
      if (!sessionStorage.getItem('e2e-ws-set')) { localStorage.setItem('otto_workspace', w); sessionStorage.setItem('e2e-ws-set', '1'); }
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    } catch { /* sandboxed frame */ }
  }, api.ws);
  const writes: string[] = [];
  page.on('request', req => {
    const u = new URL(req.url());
    if (req.method() !== 'GET' && u.pathname.includes('/api/')) writes.push(req.method() + ' ' + u.pathname);
  });
  await page.goto('/#/workflows');
  const dialog = await openDialog(page);
  await expect(page.getByTestId('wf-inv-list')).toContainText('No saved investigations yet');

  await page.getByTestId('wf-inv-question').fill('Why did the Menu build start failing?');
  await page.getByTestId('wf-inv-env').selectOption('staging');
  await page.getByTestId('wf-inv-create').click();
  await expect(page.getByTestId('wf-inv-title')).toHaveText('Why did the Menu build start failing?');

  await addObservation(page, { source: 'Kitchen CI · Menu #5', excerpt: 'ERROR: script returned exit code 2', kind: 'ci' });
  await expect(page.getByTestId('wf-inv-evidence')).toContainText('Observation · frozen');
  // Production evidence cannot slip into a staging investigation.
  await addObservation(page, { source: 'prod gateway log', env: 'prod', excerpt: 'PROD-ONLY-LINE' });
  await expect(page.getByTestId('wf-inv-ev-error')).toContainText('from prod; the investigation is staging');
  await expect(page.getByTestId('wf-inv-evidence')).not.toContainText('prod gateway log');
  await addObservation(page, { source: 'deploy shell', excerpt: 'RESTRICTED-SHELL-LINE', restricted: true, kind: 'terminal' });
  // A live link back into Otto.
  await page.getByTestId('wf-inv-ev-mode').selectOption('live');
  await page.getByTestId('wf-inv-ev-env').selectOption('staging');
  await page.getByTestId('wf-inv-ev-source').fill('Kitchen CI · Menu');
  await page.getByTestId('wf-inv-ev-route').fill('ci');
  await page.getByTestId('wf-inv-ev-restricted').setChecked(false);
  await page.getByTestId('wf-inv-ev-add').click();
  await expect(page.getByTestId('wf-inv-evidence').locator('[data-mode="live"]')).toContainText('Live link');

  await page.getByTestId('wf-inv-rel-ref').fill('abc1234');
  await page.getByTestId('wf-inv-rel-at').fill('2026-12-14T06:00');
  await dialog.getByLabel('Kind').last().selectOption('commit');
  await page.getByTestId('wf-inv-rel-add').click();
  await page.getByTestId('wf-inv-rel-add').click();
  await expect(page.getByTestId('wf-inv-related')).toContainText('Missing link');
  await page.getByTestId('wf-inv-hyp-text').fill('The edition bump broke Compile');
  await page.getByTestId('wf-inv-hyp-agent').fill('Claude');
  await page.getByTestId('wf-inv-hyp-add').click();
  await page.getByTestId('wf-inv-open-q').fill('Did #4 fail the same way?');
  await dialog.getByRole('button', { name: 'Add', exact: true }).last().click();
  await taskEvidence(page, 'investigation', true);

  // Reopen after a reload: the three kinds stay distinguishable.
  await page.reload();
  await openDialog(page);
  await page.getByTestId('wf-inv-list').getByRole('button', { name: /Why did the Menu build/ }).click();
  const ev = page.getByTestId('wf-inv-evidence');
  await expect(ev.locator('[data-mode="observation"]')).toHaveCount(2);
  await expect(ev.locator('[data-mode="live"]')).toHaveCount(1);
  await expect(ev).toContainText('ERROR: script returned exit code 2');
  await expect(ev).toContainText('May have changed since it was added');
  await expect(page.getByTestId('wf-inv-hypotheses')).toContainText('Agent suggestion · Claude');
  await expect(page.getByTestId('wf-inv-related')).toContainText('Missing link');

  // Handoff: a restricted observer sees only permitted evidence.
  await page.getByTestId('wf-inv-handoff').click();
  await page.getByTestId('wf-inv-aud-restricted').check();
  const preview = page.getByTestId('wf-inv-preview');
  await expect(preview).toContainText('ERROR: script returned exit code 2');
  await expect(preview).not.toContainText('RESTRICTED-SHELL-LINE');
  await expect(preview).not.toContainText('deploy shell');
  await expect(preview).toContainText('1 item withheld from this audience');
  await expect(preview).toContainText('Agent suggestion · Claude (unverified)');
  await expect(preview).toContainText('Did #4 fail the same way?');
  await expect(page.getByTestId('wf-inv-withheld')).toContainText('deploy shell');
  await page.getByTestId('wf-inv-summary').fill('Compile broke after the edition bump.');
  await expect(preview).toContainText('Compile broke after the edition bump.');
  await taskEvidence(page, 'handoff-restricted', true);

  // Outside Otto: reconfirm first; cancelling produces nothing.
  await page.getByTestId('wf-inv-aud-external').check();
  await page.getByTestId('wf-inv-share').click();
  await expect(page.getByTestId('wf-inv-reconfirm')).toContainText('Otto creates no ticket and sends no message');
  await taskEvidence(page, 'handoff-reconfirm');
  await page.getByTestId('wf-inv-reconfirm-cancel').click();
  await page.getByTestId('wf-inv-handoff-cancel').click();
  await expect(page.getByTestId('wf-inv')).toHaveCount(0);
  expect(writes.filter(w => /issues|jira|confluence|channels|slack|telegram|share|notif|workflows|scheduled/.test(w))).toEqual([]);

  // Another workspace never sees it.
  const other = await seedWorkspace(api.ctx, api.base, 'Investigation other');
  await page.evaluate(w => localStorage.setItem('otto_workspace', w), other);
  await page.reload();
  await openDialog(page);
  await expect(page.getByTestId('wf-inv-list')).toContainText('No saved investigations yet');
  await expect(page.getByTestId('wf-inv-list')).not.toContainText('Menu build');
});
