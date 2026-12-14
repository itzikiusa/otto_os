import { expect, test, type Page } from '@playwright/test';
import { basename } from 'node:path';
import { apiCtx } from './seed';
import { createProject, openProject, report, saveReport, status } from './securityReviewFixture';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

async function shots(page: Page, state: string) {
  const dialog = page.getByRole('dialog', { name: 'Review history' });
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 850 });
    await expectNoHorizontalOverflow(page);
    await expect.poll(() => dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
    if (!process.env.OTTO_E2E_SHOTS) continue;
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
      await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/' + state + '-' + width + '-' + scheme + '.png', animations: 'disabled' });
    }
  }
  await page.setViewportSize({ width: 1440, height: 850 });
}

test('review task uses one reminder, checks handoff, and opens its exact record without switching project', async ({ page }) => {
  test.setTimeout(90_000);
  const { ctx, base } = await apiCtx();
  const errors: string[] = [];
  page.on('pageerror', e => errors.push(e.message));
  const writes: string[] = [];
  page.on('request', req => {
    if (req.method() === 'PUT' && req.url().includes('/review-task?')) writes.push(req.url());
  });
  try {
    const name = 'Review queue ' + Date.now();
    const otherName = 'Separate project ' + Date.now();
    await createProject(ctx, base, otherName, 1);
    const project = await createProject(ctx, base, name, 1);
    const { saved } = await saveReport(ctx, project, report(1));
    await page.setViewportSize({ width: 1440, height: 850 });
    await openProject(page, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const scope = page.locator('.sec-scope-summary');
    await expect(scope).toHaveText('Imported report · ' + basename(project.root));
    await page.getByRole('button', { name: 'Review history', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'Review history' });
    const panel = dialog.getByRole('region', { name: 'Review task' });
    await dialog.getByRole('button', { name: 'Review task…' }).press('Enter');
    await panel.getByRole('button', { name: 'Assign reviewer' }).click();
    const assignee = panel.getByLabel('Assignee');
    await expect(assignee).toBeFocused();
    const self = await assignee.inputValue();
    expect(self.length).toBeGreaterThan(0);
    const save = panel.getByRole('button', { name: 'Save assignment' });
    const note = panel.getByLabel('Handoff note');
    const due = panel.getByLabel('Due at');
    const snooze = panel.getByLabel('Snooze until');
    await snooze.fill('2099-01-01T09:00');
    await expect(save).toBeDisabled();
    await due.fill('2099-01-02T09:00');
    await expect(save).toBeDisabled();
    await due.fill('2021-02-03T09:00');
    await note.fill('א'.repeat(401));
    await expect(panel).toContainText('800 bytes');
    await expect(save).toBeDisabled();
    await note.fill('Discuss the release notes');
    await shots(page, 'assignment');
    await page.keyboard.press('Escape');
    const discard = page.getByRole('dialog', { name: 'Discard changes?' });
    await discard.getByRole('button', { name: 'Cancel' }).click({ timeout: 5000 });
    await expect(note).toHaveValue('Discuss the release notes');
    await assignee.fill('example-reviewer');
    await save.click();
    const confirm = page.getByRole('dialog', { name: 'Confirm assignment' });
    await expect(confirm).toContainText('example-reviewer');
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    expect(writes).toEqual([]);
    await save.click();
    await confirm.getByRole('button', { name: 'Assign', exact: true }).click();
    await expect(panel).toContainText('Choose an active Otto user');
    await expect(note).toHaveValue('Discuss the release notes');
    await assignee.fill(self);
    await save.click();
    await expect(panel).toContainText('Reminder snoozed until');
    const taskUrl = writes[0];
    expect(taskUrl).toContain(saved.slice(base.length) + '/review-task?fingerprint=');
    const read = async () => (await (await ctx.get(taskUrl)).json()).task;
    const original = await read();
    expect(original.assignee).toBe(self);
    const notices = async (id: string) => ((await (await ctx.get(base + '/api/v1/notifications')).json()) as { source_key: string }[])
      .filter(n => n.source_key === 'review-task:' + id);
    expect(await notices(original.id)).toEqual([]);
    await panel.getByRole('button', { name: 'Edit assignment' }).click();
    await panel.getByRole('button', { name: 'Clear snooze' }).click();
    await expect(snooze).toHaveValue('');
    // A second writer changes this same assignment. The older form must
    // refresh before the operator can write again.
    const changed = await ctx.put(taskUrl, { data: {
      expected_id: original.id, assignee: self, reason: 'New instructions',
    } });
    await expect(changed).toBeOK();
    expect(await panel.locator('input').evaluateAll(nodes => nodes.filter(n => !(n as HTMLInputElement).validity.valid).map(n => [n.outerHTML, (n as HTMLInputElement).validationMessage]))).toEqual([]);
    await save.click();
    await expect(panel).toContainText('assignment changed');
    expect((await read()).reason).toBe('New instructions');
    await panel.getByRole('button', { name: 'Discard draft and refresh' }).click();
    await expect(panel).toContainText('New instructions');
    await panel.getByRole('button', { name: 'Edit assignment' }).click();
    await due.fill('2021-02-03T10:00');
    await save.click();
    await expect(panel).toContainText('Assignment saved.');
    const overdue = await read();
    await expect.poll(() => notices(overdue.id)).toHaveLength(1);
    await status(ctx, saved, 1, 1);
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    await page.goto('/#/ide');
    await page.getByTestId('ide-target-switcher').click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: otherName }).first().click({ timeout: 5000 });
    await expect(page.getByTestId('ide-target-switcher')).toContainText(otherName);
    const bell = page.getByRole('button', { name: /^Notifications/ }).first();
    await expect(bell).toHaveAccessibleName(/unread/);
    await bell.click();
    const inbox = page.getByRole('dialog', { name: 'Notifications' });
    await inbox.getByText('Review task due', { exact: true }).click({ timeout: 5000 });
    await expect(page).toHaveURL(new RegExp('ide/security/review/' + overdue.id + '$'));
    await expect(panel).toContainText('New instructions');
    await expect(dialog).toContainText('No recorded changes');
    await expect(dialog).toContainText(name);
    await expect(page.getByTestId('ide-target-switcher')).toContainText(otherName);
    await shots(page, 'reminder');
    await panel.getByRole('button', { name: 'Remove assignment…' }).click();
    await page.getByRole('dialog', { name: 'Remove assignment?' }).getByRole('button', { name: 'Remove' }).click();
    await expect(panel).toContainText('Unassigned');
    expect(await read()).toBeNull();
    await expect.poll(() => notices(overdue.id)).toHaveLength(0);
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    await expect(page.getByTestId('ide-target-switcher')).toContainText(otherName);
    await page.goto('/#/ide/security/review/' + overdue.id);
    const expired = page.getByRole('dialog', { name: 'Review task' });
    await expect(expired).toContainText('reminder expired');
    await expect(expired).not.toContainText('New instructions');
    await expect(expired.getByRole('button', { name: 'Retry' })).toBeVisible();
    await expired.getByRole('button', { name: 'Close', exact: true }).last().click();
    await expect(expired).toBeHidden();
    await status(ctx, saved, 1, 1);
    expect(errors).toEqual([]);
  } finally { await ctx.dispose(); }
});

test('a snoozed review becomes overdue and hands off once, retiring the prior link', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Review handoff ' + Date.now();
    const project = await createProject(ctx, base, name, 1);
    const { saved, scanId } = await saveReport(ctx, project, report(1));
    const fingerprint: string = (await (await ctx.get(saved)).json()).findings[0].fingerprint;
    const due = '2031-05-08T11:00:05.125Z';
    const end = '2031-05-08T12:00:15.000Z';
    await page.clock.setFixedTime(new Date('2031-05-08T10:00:00Z'));
    // Only the assignment responses are simulated. No second account is required.
    const updates: unknown[] = [];
    let task = { id: 'first-owner', assignee: 'lee', due_at: due, snoozed_until: end as string | null, reason: 'Release notes' };
    await page.route('**/review-task?*', route => {
      if (route.request().method() === 'PUT') {
        updates.push(route.request().postDataJSON());
        task = { ...task, id: 'second-owner', assignee: 'sam', snoozed_until: null, reason: 'Follow up with Sam' };
      }
      return route.fulfill({ json: { task, can_edit: task.id === 'first-owner' } });
    });
    await page.route('**/ide/security/review-tasks/*', route => route.fulfill({ json: {
      project_id: project.id, scan_id: scanId, fingerprint, title: 'Saved handoff record',
    } }));
    await openProject(page, project, name);
    await page.goto('/#/ide/security/review/first-owner');
    const dialog = page.getByRole('dialog', { name: 'Review history' });
    const panel = dialog.getByRole('region', { name: 'Review task' });
    await expect(panel).toContainText('Assigned to lee');
    await expect(panel).toContainText('Reminder snoozed until');
    await expect(panel).not.toContainText('Overdue');
    await page.clock.setFixedTime(new Date(due));
    await expect(panel).toContainText('Overdue since');
    await expect(panel).toContainText('Reminder snoozed until');
    await page.clock.setFixedTime(new Date(end));
    await expect(panel).not.toContainText('Reminder snoozed until');
    await panel.getByRole('button', { name: 'Edit assignment' }).press('Enter');
    await expect(panel.getByLabel('Snooze until')).toHaveValue('');
    await panel.getByLabel('Assignee').fill('sam');
    await panel.getByLabel('Handoff note').fill('Follow up with Sam');
    await panel.getByRole('button', { name: 'Save assignment' }).press('Enter');
    const confirm = page.getByRole('dialog', { name: 'Confirm assignment' });
    await expect(confirm).toContainText('sam instead of lee');
    expect(updates).toEqual([]);
    await confirm.getByRole('button', { name: 'Assign', exact: true }).press('Enter');
    await expect(panel).toContainText('Assigned to sam');
    await expect(panel).toContainText('Overdue since');
    await expect(panel.getByRole('button')).toHaveCount(0);
    expect(updates).toEqual([{ expected_id: 'first-owner', assignee: 'sam', due_at: due, snoozed_until: null, reason: 'Follow up with Sam' }]);
    await shots(page, 'handoff');
    // A handoff can land between the target lookup and the assignment read.
    // Reopening an older link must never show the new owner’s assignment.
    await page.reload();
    const expired = page.getByRole('dialog', { name: 'Review task' });
    await expect(expired).toContainText('reminder expired');
    await expect(page.locator('body')).not.toContainText('Follow up with Sam');
    await expect(page.locator('body')).not.toContainText('Saved handoff record');
    await expired.getByRole('button', { name: 'Close', exact: true }).last().click();
    await expect(expired).toBeHidden();
    await page.goto('/#/ide/security/review/second-owner');
    await expect(panel).toContainText('Follow up with Sam');
    await expect(panel.getByRole('button')).toHaveCount(0);
    await status(ctx, saved, 1, 1);
    expect(updates).toHaveLength(1);
  } finally { await ctx.dispose(); }
});
