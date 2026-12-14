import { expect, test, type Page } from '@playwright/test';
import { readFileSync } from 'node:fs';
import type { ReviewPolicyChange, ReviewPolicyState } from '../src/lib/api/types';
import { apiCtx } from './seed';
import { createProject, openProject, report, saveReport } from './securityReviewFixture';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 820 } });

async function compare(page: Page, project: { id: string }, name: string) {
  await taskTheme(page);
  await openProject(page, project, name);
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  const panel = page.getByTestId('ide-security-page');
  await panel.getByTestId('security-review-rules').locator('summary').click();
  await panel.getByRole('button', { name: 'Compare CI policies…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Compare CI policies' });
  await expect(dialog).toContainText('3 total · 3 open');
  return dialog;
}

async function confirmChange(page: Page, name: string) {
  await page.getByTestId('shared-limits').getByRole('button', { name, exact: true }).click();
  const question = page.getByRole('dialog', { name: name + '?', exact: true });
  await question.getByRole('button', { name, exact: true }).click();
  await expect(question).toBeHidden();
}

test('real count proposal survives reopening and another person must approve it', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Team limits ' + info.project.name;
    const project = await createProject(ctx, base, name, 3);
    await saveReport(ctx, project, report(3));
    const path = project.security + '/review-policy';
    const requests: string[] = [];
    page.on('request', req => { if (req.url().endsWith('/review-policy')) requests.push(req.method()); });
    const dialog = await compare(page, project, name);
    const field = dialog.getByRole('group', { name: /Proposed/ }).getByLabel('Open items', { exact: true });
    const limit = String(Date.now() * 2 + Number(info.project.name === 'desktop-webkit'));
    await field.fill(limit);
    expect(requests).toEqual([]);
    const area = dialog.getByTestId('shared-limits');
    const summary = area.locator('summary').first();
    await summary.click();
    const pick = area.getByLabel('Shared version');
    await expect(pick).toBeVisible();
    await expect(area.getByTestId('effective-limits')).toContainText('No limits');
    await expect(area.getByTestId('effective-limits')).not.toContainText('Would pass');
    await summary.focus();
    const tab = info.project.name === 'desktop-webkit' ? 'Alt+Tab' : 'Tab';
    await page.keyboard.press(tab);
    await expect(area.getByRole('button', { name: 'Refresh shared limits' })).toBeFocused();
    await page.keyboard.press(tab);
    await expect(pick).toBeFocused();
    const reason = area.getByRole('textbox', { name: 'Proposal reason' });
    const rationale = 'Reduce the queue\nRevisit next week';
    await expect(reason).toHaveAccessibleDescription(/Only you and administrators/);
    await reason.fill('🌿'.repeat(501));
    await expect(area.getByText('Use 500 characters or fewer.')).toBeVisible();
    await expect(area.getByRole('button', { name: 'Propose limits' })).toBeDisabled();
    await reason.fill('🌿'.repeat(500));
    await expect(area.getByText('500 of 500 characters')).toBeVisible();
    await expect(area.getByRole('button', { name: 'Propose limits' })).toBeEnabled();
    await reason.fill('  ' + rationale + '  ');
    await area.getByRole('button', { name: 'Propose limits' }).click();
    const preview = page.getByRole('dialog', { name: 'Propose limits?' });
    await expect(preview.locator('blockquote[dir=auto]')).toHaveText(rationale);
    await expect(preview.locator('.cf-msg')).not.toContainText(rationale);
    await expect(preview).toContainText('Only you and administrators can read this reason.');
    await taskEvidence(page, 'proposal-confirm');
    await preview.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(reason).toHaveValue('  ' + rationale + '  ');
    expect(requests).toEqual(['GET']);
    // Another browser in this same test run may submit a draft at the same revision.
    // Review the updated collection explicitly before attempting the new change.
    for (let i = 0; i < 2; i++) {
      await confirmChange(page, 'Propose limits');
      await expect(area).toContainText(/Proposal saved|Shared limits changed/);
      if (await area.getByText('Proposal saved for approval.').count()) break;
      await area.getByRole('button', { name: 'Refresh shared limits' }).click();
      await expect(pick).toBeVisible();
      await expect(field).toHaveValue(limit);
      await expect(reason).toHaveValue('  ' + rationale + '  ');
    }
    await expect(area).toContainText('Another administrator must approve');
    const id = await pick.inputValue();
    expect(Number(id)).toBeGreaterThan(0);
    await expect(area.getByRole('button', { name: 'Promote to default' })).toHaveCount(0);
    const response = await ctx.get(path);
    await expect(response).toBeOK();
    const saved: ReviewPolicyState = await response.json();
    expect(saved.history.find(e => e.action === 'propose' && e.version_id === Number(id))?.rationale).toBe(rationale);
    expect(saved.versions.find(v => v.id === Number(id))).toMatchObject({
      approved: false, mine: true, limits: { version: 1, max_open: Number(limit) },
    });
    await summary.click();
    await summary.click();
    await expect(pick).toHaveValue(id);
    await expect(area.getByTestId('candidate-limits')).toContainText('Would pass');
    await area.getByText('Change history', { exact: true }).click();
    await expect(area.locator('li .saved-note').filter({ hasText: rationale }).first()).toBeVisible();
    await taskEvidence(page, 'saved-proposal');
  } finally {
    await ctx.dispose();
  }
});

test('preview compares the same totals on promotion, pin, restore, conflict and read-only refresh', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Policy history ' + info.project.name;
    const project = await createProject(ctx, base, name, 3);
    await saveReport(ctx, project, report(3));
    const created_at = '2026-10-14T12:30:00Z';
    const state: ReviewPolicyState = {
      revision: 3, default_id: 1, pin_id: null, can_edit: true, can_promote: true,
      versions: [1, 2].map(id => ({
        id, created_at, mine: false, approved: id === 1, limits: { version: 1, max_open: id === 1 ? 3 : 1 },
      })),
      history: [],
    };
    const writes: ReviewPolicyChange[] = [];
    await page.route('**/security/review-policy', route => {
      if (route.request().method() === 'GET') return route.fulfill({ json: state });
      const change: ReviewPolicyChange = route.request().postDataJSON();
      writes.push(change);
      if (state.revision !== change.revision) return route.fulfill({ status: 409, json: { message: 'Stale' } });
      if (change.action === 'propose') return route.abort();
      const version_id = change.action === 'unpin' ? state.pin_id! : change.version_id;
      if (change.action === 'pin') state.pin_id = version_id;
      else if (change.action === 'unpin') state.pin_id = null;
      else {
        state.default_id = version_id;
        state.versions.find(v => v.id === version_id)!.approved = true;
      }
      state.history.unshift({ action: change.action, version_id, created_at, actor_id: 'reviewer',
        ...('review_note' in change && { review_note: change.review_note }) });
      state.revision++;
      return route.fulfill({ json: state });
    });
    const dialog = await compare(page, project, name);
    const area = dialog.getByTestId('shared-limits');
    await area.locator('summary').first().click();
    const pick = area.getByLabel('Shared version');
    const current = area.getByTestId('effective-limits');
    const candidate = area.getByTestId('candidate-limits');
    await pick.selectOption('2');
    await expect(current).toContainText('Would pass');
    const original = await current.innerText();
    await expect(candidate).toContainText('Would fail');
    const reviewNote = area.getByRole('textbox', { name: 'Review note' });
    await expect(reviewNote).toHaveAccessibleDescription(/Only administrators/);
    await reviewNote.fill('Discard this note on selection change');
    await pick.selectOption('1');
    await pick.selectOption('2');
    await expect(reviewNote).toHaveValue('');
    await reviewNote.fill('  Checked saved totals  ');
    await taskEvidence(page, 'before-promotion');
    await confirmChange(page, 'Promote to default');
    expect(writes[0]).toMatchObject({ action: 'promote', review_note: 'Checked saved totals' });
    await expect(current).toContainText('Would fail');
    await confirmChange(page, 'Pin to project');
    await expect(area).toContainText('Pinned to version 2');
    await pick.selectOption('1');
    await expect(reviewNote).toHaveValue('');
    await reviewNote.fill('סף זמני');
    await confirmChange(page, 'Restore default');
    expect(writes[2]).toMatchObject({ action: 'restore', review_note: 'סף זמני' });
    await expect(area).toContainText('Default · Version 1');
    await expect(area).toContainText('Pinned to version 2');
    await expect(current).toContainText('Would fail');
    await confirmChange(page, 'Follow default');
    await expect(current).toHaveText(original);
    const download = page.waitForEvent('download');
    await current.getByRole('button', { name: 'Export effective policy' }).click();
    const file = info.outputPath('effective.json');
    await (await download).saveAs(file);
    expect(JSON.parse(readFileSync(file, 'utf8'))).toEqual({ version: 1, max_open: 3 });
    await area.getByText('Change history', { exact: true }).click();
    await expect(area.getByRole('listitem')).toHaveCount(4);
    await expect(area.locator('li .saved-note[dir=auto]')).toHaveCount(2);
    await expect(area).toContainText('Checked saved totals');
    await expect(area).toContainText('סף זמני');
    for (const request of writes.filter(w => ['pin', 'unpin'].includes(w.action))) {
      expect(request).not.toHaveProperty('review_note');
    }
    await area.getByRole('listitem').first().scrollIntoViewIfNeeded();
    await taskEvidence(page, 'restored');
    const viewport = page.viewportSize()!;
    await page.setViewportSize({ width: 390, height: 844 });
    await area.getByRole('listitem').last().scrollIntoViewIfNeeded();
    await expect(area.getByRole('listitem').last()).toBeInViewport();
    expect(await area.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    await taskEvidence(page, 'restored-phone');
    await page.setViewportSize(viewport);
    // A colleague changes the default while this view still shows the earlier comparison.
    state.default_id = 2;
    state.revision++;
    const field = dialog.getByRole('group', { name: /Proposed/ }).getByLabel('Open items', { exact: true });
    await field.fill('2');
    await confirmChange(page, 'Pin to project');
    await expect(area.getByRole('alert')).toContainText('Refresh shared limits');
    await expect(area.getByRole('button', { name: 'Pin to project' })).toBeDisabled();
    await area.getByRole('alert').scrollIntoViewIfNeeded();
    await taskEvidence(page, 'conflict');
    state.can_edit = state.can_promote = false;
    state.history.forEach(event => event.actor_id = null);
    await area.getByRole('button', { name: 'Refresh shared limits' }).click();
    await expect(field).toHaveValue('2');
    await expect(current).toContainText('Would fail');
    await expect(candidate).toContainText('Would pass');
    await expect(pick).toHaveValue('1');
    await expect(area.getByRole('button', { name: /Pin to project|Restore default/ })).toHaveCount(0);
    await pick.selectOption('');
    await expect(candidate).toContainText('Would fail');
    await expect(area.getByRole('button', { name: 'Propose limits' })).toHaveCount(0);
    await pick.selectOption('2');
    await expect(area.getByRole('button', { name: /Pin to project|Restore default/ })).toHaveCount(0);
    await expect(area.getByRole('listitem')).toHaveCount(4);
    await expect(area).not.toContainText('reviewer');
    await expect(area).not.toContainText('Checked saved totals');
    await expect(area).not.toContainText('סף זמני');
    expect(writes.map(w => [w.revision, w.action])).toEqual([
      [3, 'promote'], [4, 'pin'], [5, 'restore'], [6, 'unpin'], [7, 'pin'],
    ]);
  } finally {
    await ctx.dispose();
  }
});

test('a stale note stays with the same decision and a lost reply never repeats a promotion', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Review notes ' + info.project.name;
    const project = await createProject(ctx, base, name, 3);
    await saveReport(ctx, project, report(3));
    const created_at = '2026-10-14T12:30:00Z';
    const state: ReviewPolicyState = {
      revision: 2, default_id: 1, pin_id: null, can_edit: true, can_promote: true, history: [],
      versions: [1, 2].map(id => ({
        id, created_at, mine: false, approved: id === 1, limits: { version: 1, max_open: id },
      })),
    };
    const writes: ReviewPolicyChange[] = [];
    await page.route('**/security/review-policy', route => {
      if (route.request().method() === 'GET') return route.fulfill({ json: state });
      const body: ReviewPolicyChange = route.request().postDataJSON();
      writes.push(body);
      if (body.action !== 'promote') return route.abort();
      if (body.revision !== state.revision) return route.fulfill({ status: 409, json: { message: 'Changed' } });
      state.revision++;
      state.versions[1].approved = true;
      state.default_id = 2;
      state.history.push({ action: 'promote', version_id: 2, created_at, actor_id: 'reviewer', review_note: body.review_note });
      return route.abort('connectionreset');
    });
    const dialog = await compare(page, project, name);
    const area = dialog.getByTestId('shared-limits');
    const pick = area.getByLabel('Shared version');
    const note = area.getByRole('textbox', { name: 'Review note' });
    const refresh = area.getByRole('button', { name: 'Refresh shared limits' });
    const approval = 'Confirm after a second comparison';
    await area.locator('summary').first().click();
    await pick.selectOption('2');
    await note.fill(approval);
    state.revision++;
    await confirmChange(page, 'Promote to default');
    await expect(area.getByRole('alert')).toContainText('Shared limits changed');
    await refresh.click();
    await expect(note).toHaveValue(approval);
    expect(writes).toHaveLength(1);
    await confirmChange(page, 'Promote to default');
    await expect(area.getByRole('alert')).toContainText('Couldn’t confirm');
    await expect(area.getByRole('button', { name: 'Promote to default' })).toBeDisabled();
    await refresh.click();
    await expect(area).toContainText('Default · Version 2');
    await expect(note).toHaveCount(0);
    await area.getByText('Change history', { exact: true }).click();
    await expect(area.locator('li .saved-note')).toHaveText(approval);
    await pick.selectOption('1');
    await expect(note).toHaveValue('');
    await expect(area.getByRole('button', { name: 'Restore default' })).toBeEnabled();
    await taskEvidence(page, 'approval-after-lost-response');
    expect(writes).toEqual([2, 3].map(revision => ({
      revision, action: 'promote', version_id: 2, review_note: approval,
    })));
  } finally {
    await ctx.dispose();
  }
});
