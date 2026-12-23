// A real saved report and review counts on the isolated daemon. All Jira
// operations, including the daemon's receipt endpoints, stay in this test's browser context.
import { expect, test as baseTest, type Page, type TestInfo } from './productTest';
import { createHash } from 'node:crypto';
import { writeFileSync } from 'node:fs';
import type { CreateIssueReq, IssueDetail, IssueFollowUp, JiraCreateRequirements, RecoverIssueFollowUp } from '../src/lib/api/types';
import { apiCtx } from './seed';
import { createProject, report, saveReport, status } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

const account = { id: 'acct_fixture', user_id: 'u', provider: 'jira', label: 'Fixture Jira', email: 'fixture@example.invalid',
  base_url: 'https://jira.example.invalid', token_expires_at: null, created_at: '2026-12-14T00:00:00Z' };
const issue = { key: 'FIX-1', url: account.base_url + '/browse/FIX-1' };
const linked: IssueFollowUp = { status: 'linked', issue };
const optional: JiraCreateRequirements = {
  description_allowed: true, description_required: false, additional_required: [],
};
type FieldReply = JiraCreateRequirements | 'unavailable' | 'legacy';
const pending = (attempt_id: string, can_retry = false): IssueFollowUp =>
  ({ status: 'pending', project_key: 'FIX', attempt_id, can_retry });

function gate() {
  let release!: () => void;
  const wait = new Promise<void>(resolve => { release = resolve; });
  return { release, wait };
}

async function fixture(page: Page, info: TestInfo, daemon: Awaited<ReturnType<typeof apiCtx>>) {
  const { ctx, base } = daemon;
  const name = 'Jira follow-up ' + info.testId.slice(-8) + '-' + info.repeatEachIndex;
  const project = await createProject(ctx, base, name, 1);
  const { saved, scanId } = await saveReport(ctx, project, report(1));
  const before = (await status(ctx, saved, 1, 1)).counts;
  const detail = await ctx.get(saved);
  await expect(detail).toBeOK();
  const { findings } = await detail.json();
  expect(findings).toHaveLength(1);
  const id = createHash('sha256').update(JSON.stringify([project.id, scanId, findings[0].fingerprint])).digest('hex');
  const reads: string[] = [];
  const creates: { retry: string | null; body: CreateIssueReq }[] = [];
  const links: RecoverIssueFollowUp[] = [];
  const updates: string[] = [];
  const unexpected: string[] = [];
  const slowRead = gate();
  const slowReadFinished = gate();
  const slowLink = gate();
  const slowFields = gate();
  const slowFieldsFinished = gate();
  const fieldReads: string[] = [];
  const service = {
    fields: { Task: optional, Bug: optional } as Record<'Task' | 'Bug', FieldReply>,
    delayTaskFields: false,
    receipt: { status: 'clear' } as IssueFollowUp | 'unavailable' | 'refused',
    afterCreate: linked as IssueFollowUp,
    createReply: 'lost' as 'lost' | 'created' | 'invalid',
    accepted: 0,
    statusReads: 0,
    issueStatus: null as string | null,
    issueUnavailable: 404,
    refuseReceiptReads: false,
    slowAccount: false,
    secondSite: '',
    delayLink: false,
    staleLink: false,
    loseLinkReply: false,
  };
  await page.context().route('https://jira.example.invalid/**', route => {
    unexpected.push('external navigation');
    return route.abort();
  });
  await page.context().route(/\/api\/v1\/issue\//, async route => {
    const req = route.request();
    const { pathname, searchParams } = new URL(req.url());
    const method = req.method();
    const path = pathname.split('/api/v1/issue/')[1];
    const reject = () => {
      unexpected.push(method + ' ' + path);
      return route.abort();
    };
    if (method === 'GET') {
      if (path === 'accounts') {
        const other = { ...account, id: 'other', label: 'Other Jira', base_url: service.secondSite || account.base_url };
        return route.fulfill({ json: service.slowAccount || service.secondSite ? [other, account] : [account] });
      }
      if (path === 'projects') return route.fulfill({ json: {
        items: [{ key: 'FIX', name: 'Fixture project' }], truncated: false,
      } });
      if (path === 'acct_fixture/FIX/issue-types' || (service.secondSite && path === 'other/FIX/issue-types')) {
        if (!searchParams.toString()) return route.fulfill({ json: ['Bug', 'Task'] });
        const kind = searchParams.get('requirements_for');
        if (kind !== 'Task' && kind !== 'Bug') return reject();
        expect([...searchParams]).toEqual([['requirements_for', kind]]);
        expect(req.postData()).toBeNull();
        fieldReads.push(kind);
        const reply = service.fields[kind];
        const delayed = service.delayTaskFields && kind === 'Task';
        if (delayed) await slowFields.wait;
        try {
          // A 4xx is final. The client repeats a 503 by itself just after boot,
          // so the reads counted below would depend on how fast the page opened.
          if (reply === 'unavailable') await route.fulfill({ status: 424, json: { message: 'Fields unavailable' } });
          else await route.fulfill({ json: reply === 'legacy' ? ['Bug', 'Task'] : reply });
        } finally {
          if (delayed) slowFieldsFinished.release();
        }
        return;
      }
      if (path === 'acct_fixture/FIX-1') {
        service.statusReads++;
        expect([...searchParams]).toEqual([]);
        if (service.issueStatus === null) {
          return route.fulfill({ status: service.issueUnavailable, json: { message: 'Unrelated error text' } });
        }
        const detail: IssueDetail = { ...issue, summary: 'Unrelated text', status: service.issueStatus,
          issue_type: 'Task', description: 'Unrelated description', assignee: null };
        return route.fulfill({ json: detail });
      }
      if (path !== 'acct_fixture/issues' && path !== 'other/issues') return reject();
      expect([...searchParams]).toEqual([['follow_up_id', id]]);
      reads.push(path);
      if (path === 'other/issues') {
        if (service.secondSite) return route.fulfill({ json: { status: 'clear' } });
        await slowRead.wait;
        try { await route.fulfill({ json: linked }); }
        finally { slowReadFinished.release(); }
        return;
      }
      if (service.refuseReceiptReads || service.receipt === 'refused') return route.abort('connectionrefused');
      return service.receipt === 'unavailable'
        ? route.fulfill({ status: 503, json: { message: 'Receipt unavailable' } })
        : route.fulfill({ json: service.receipt });
    }
    if (path !== 'acct_fixture/issues') return reject();
    if (method === 'POST') {
      const retry = searchParams.get('retry_attempt_id');
      creates.push({ retry, body: req.postDataJSON() });
      expect(searchParams.get('follow_up_id')).toBe(id);
      expect([...searchParams.keys()].sort()).toEqual(retry ? ['follow_up_id', 'retry_attempt_id'] : ['follow_up_id']);
      const current = service.receipt;
      const allowed = typeof current !== 'string' && (retry
        ? current.status === 'pending' && current.can_retry && current.attempt_id === retry
        : current.status === 'clear');
      if (!allowed) return route.fulfill({ status: 409, json: { message: 'The attempt changed.' } });
      if (service.createReply === 'invalid') {
        return route.fulfill({ status: 400, json: {
          message: 'invalid: cannot create the issue in project FIX\n- required fields missing: Squad (customfield_1) — pass them in the request',
        } });
      }
      if (service.createReply === 'created') {
        service.receipt = linked;
        service.accepted++;
        return route.fulfill({ json: issue });
      }
      service.receipt = service.afterCreate;
      if (retry) return route.fulfill({ status: 409, json: { message: 'The attempt changed.' } });
      if (service.receipt.status === 'linked') service.accepted++;
      return route.abort('connectionreset');
    }
    if (method === 'PUT') {
      expect([...searchParams]).toEqual([]);
      const recovery: RecoverIssueFollowUp = req.postDataJSON();
      links.push(recovery);
      if (recovery.key === 'FIX-999') {
        return route.fulfill({ status: 404, json: { message: 'Issue not found in FIX' } });
      }
      if (service.delayLink) await slowLink.wait;
      if (service.staleLink) {
        service.receipt = pending('replacement');
        return route.fulfill({ status: 409, json: { message: 'The attempt changed.' } });
      }
      service.receipt = linked;
      if (service.loseLinkReply) return route.abort('connectionreset');
      return route.fulfill({ json: issue });
    }
    return reject();
  });

  const draft = page.getByRole('dialog', { name: 'Follow up on finding' });
  const button = (name: string) => draft.getByRole('button', { name, exact: true });
  const review = button('Review Jira issue…');
  const confirm = page.getByRole('alertdialog').or(page.getByRole('dialog', { name: /^(Create Jira issue|Link existing issue|Retry Jira creation)\?$/ })).last();
  const description = draft.getByLabel('Description');
  const panel = page.getByTestId('ide-security-page');
  async function open(reload = false) {
    if (reload) {
      await page.reload();
      await expect(page.getByTestId('ide-target-switcher')).toContainText(name, { timeout: 20_000 });
      // The persisted route mounts after the switcher. It has no Security opener.
      await expect(panel).toBeVisible({ timeout: 20_000 });
    } else {
      await openReviewProject(page, ctx, base, project, name);
      await page.getByRole('button', { name: 'Security', exact: true }).click();
    }
    await showJira();
  }
  async function showJira(view = page) {
    const group = view.getByTestId('ide-security-page').getByTestId('security-finding-group').first();
    await expect(group).toBeVisible({ timeout: 20_000 });
    // WebKit can paint the unstyled list first. The action moves below the
    // fold when its grid stylesheet lands, even after a successful scroll.
    await expect(group.locator('.sec-row-toggle')).toHaveCSS('display', 'grid');
    const show = group.getByRole('button', { name: 'Show details' });
    if (await show.count()) await show.first().click();
    await group.getByRole('button', { name: 'Follow up…' }).click();
    const followUp = view.getByRole('dialog', { name: 'Follow up on finding' });
    await expect(followUp).toBeVisible();
    await followUp.getByRole('button', { name: 'Jira issue', exact: true }).click();
  }
  async function selectProject() {
    await draft.getByLabel('Jira project').selectOption('FIX');
    await expect(draft.getByLabel('Issue type')).toHaveValue('Task');
  }
  async function confirmAction(name: string) {
    await confirm.getByRole('button', { name, exact: true }).click();
    await expect(confirm).toBeHidden();
  }
  // Product edits the Jira issue. The report dialog only edits the local draft.
  // Use a synthetic Product story mapped to the exact linked account and key.
  async function openLinkedStory(view: Page) {
    expect(service.receipt).toEqual(linked);
    const workspace = await page.evaluate(() => localStorage.getItem('otto_workspace'));
    expect(workspace).toBeTruthy();
    const full = { ...issue, id: '1', summary: 'Fixture task', status: service.issueStatus,
      issue_type: 'Task', description_md: 'Original task description.', priority: 'High',
      labels: [], fields: [], comments: [], history: [], attachments: [], links: [] };
    const response = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/product/drafts', {
      data: { title: full.summary, body_md: full.description_md },
    });
    await expect(response).toBeOK();
    const detail = await response.json();
    const story = { ...detail.story, source_kind: 'jira', account_id: account.id, source_key: issue.key, url: issue.url };
    await view.route('**/product/stories/' + story.id, route => route.fulfill({ json: {
      ...detail, story, source: { ...detail.source, body_md: full.description_md },
    } }));
    const url = '**/api/v1/issue/' + account.id + '/' + issue.key + '/';
    await view.route(url + 'full', route => route.fulfill({ json: full }));
    await view.route(url + 'editmeta', route => route.fulfill({ json: [] }));
    await view.route(url + 'devstatus**', route => route.fulfill({ json: { branches: [], commits: [], pull_requests: [] } }));
    await view.route(url + 'description', route => {
      const req = route.request();
      expect(req.method()).toBe('PUT');
      const body = req.postDataJSON();
      expect(body).toEqual({ body_md: expect.any(String) });
      updates.push(body.body_md);
      full.description_md = body.body_md;
      return route.fulfill({ json: full });
    });
    await view.goto('/#/product/' + story.id);
  }
  async function verify() {
    expect(unexpected).toEqual([]);
    expect((await status(ctx, saved, 1, 1)).counts).toEqual(before);
    writeFileSync(info.outputPath('jira-inert.json'), JSON.stringify({
      creates: creates.length, mockAccepted: service.accepted, links: links.length, updates: updates.length,
      receiptReads: reads.length, statusReads: service.statusReads, fieldReads,
      reviewUnchanged: true, provider: 'synthetic', receipt: 'synthetic',
    }, null, 2));
  }
  return { service, id, reads, creates, links, project, slowRead, slowReadFinished, slowLink, draft, button, description,
    fieldReads, slowFields, slowFieldsFinished, review, confirm, open, showJira, selectProject, confirmAction, verify,
    openLinkedStory, updates };
}

const test = baseTest.extend<{ jira: Awaited<ReturnType<typeof fixture>> }>({
  jira: async ({ page }, use, info) => {
    const daemon = await apiCtx();
    try {
      await taskTheme(page);
      const jira = await fixture(page, info, daemon);
      try { await use(jira); }
      finally { jira.slowRead.release(); jira.slowLink.release(); jira.slowFields.release(); }
      await jira.verify();
    } finally { await daemon.ctx.dispose(); }
  },
});

test.use({ serviceWorkers: 'block' });
test.describe.configure({ timeout: 120_000 });

test('Jira follow-up previews sanitized content and restores a lost reply after reload with one create', async ({ page, jira }) => {
  const { confirm, creates, draft, description, review, button, confirmAction } = jira;
  await jira.open();
  await jira.selectProject();
  const original = await description.inputValue();
  await review.click();
  await expect(confirm).toContainText('Create a Task in FIX on https://jira.example.invalid?');
  await expect(confirm).toContainText('Jira account: Fixture Jira');
  await expect(confirm).toContainText('People with issue access can read the title and description. Jira may notify them.');
  await expect(confirm).toContainText('Review SAST finding');
  const preview = await confirm.textContent();
  for (const leak of [jira.project.root, 'sample.txt', 'Example for report review']) expect(preview).not.toContain(leak);
  await taskEvidence(page, 'jira-preview', true);
  await confirmAction('Cancel');
  expect(creates).toEqual([]);

  await review.click();
  await confirmAction('Create issue');
  await expect(draft).toContainText('Linked FIX-1');
  await expect(button('Open in Jira')).toBeVisible();
  await expect(review).toHaveCount(0);
  await expect(description).toHaveValue(original);
  expect(creates).toHaveLength(1);
  expect(creates[0]).toMatchObject({ retry: null, body: {
    project_key: 'FIX', issue_type: 'Task', summary: 'Review SAST finding', description: original.trim(),
  } });
  expect(jira.reads.length).toBeGreaterThanOrEqual(2);
  await taskEvidence(page, 'jira-lost-reply');
  const beforeReload = jira.reads.length;
  await jira.open(true);
  await expect(draft).toContainText('Linked FIX-1');
  expect(jira.reads.length).toBeGreaterThan(beforeReload);
  await expect(description).toHaveValue(original);
  await expect(review).toHaveCount(0);
  await taskEvidence(page, 'jira-restored', true);
  await button('Add key to draft').click();
  await expect(description).toHaveValue(/FIX-1$/);
  expect(creates).toHaveLength(1);
  expect(jira.links).toEqual([]);
});

test('Jira follow-up in two confirmed windows recovers one link after a lost reply and a failed receipt read', async ({ page, jira }) => {
  const { draft, description, review, service, creates, reads, button } = jira;
  await jira.open();
  await jira.selectProject();
  await description.fill('First window draft.');
  await review.click();
  await expect(jira.confirm).toBeVisible();

  // Both windows read the same clear receipt and prepare their own drafts
  // before either user confirms. The first response and its reread are lost.
  const other = await page.context().newPage();
  await taskTheme(other);
  await other.goto(page.url());
  await jira.showJira(other);
  const otherDraft = other.getByRole('dialog', { name: 'Follow up on finding' });
  await otherDraft.getByLabel('Jira project').selectOption('FIX');
  await expect(otherDraft.getByLabel('Issue type')).toHaveValue('Task');
  await otherDraft.getByLabel('Description').fill('Second window draft.');
  await otherDraft.getByRole('button', { name: 'Review Jira issue…' }).click();
  const submit = other.getByRole('button', { name: 'Create issue', exact: true });
  await expect(submit).toBeVisible();
  expect(reads).toEqual(['acct_fixture/issues', 'acct_fixture/issues']);
  expect(creates).toEqual([]);
  service.refuseReceiptReads = true;
  await jira.confirmAction('Create issue');
  await expect(draft).toContainText('Couldn’t check the Jira receipt.');
  await expect(description).toHaveValue('First window draft.');
  for (const name of ['Review Jira issue…', 'Link existing issue…', 'Review retry…']) await expect(button(name)).toHaveCount(0);
  expect(creates).toHaveLength(1);
  expect(service.accepted).toBe(1);
  await taskEvidence(page, 'jira-create-receipt-unavailable');

  service.refuseReceiptReads = false;
  const [conflict] = await Promise.all([
    other.waitForResponse(r => r.request().method() === 'POST' && r.url().includes('/acct_fixture/issues?')),
    submit.click(),
  ]);
  expect(conflict.status()).toBe(409);
  await expect(otherDraft).toContainText('Linked FIX-1');
  await expect(otherDraft.getByLabel('Description')).toHaveValue('Second window draft.');
  await expect(otherDraft.getByRole('button', { name: /Review (retry|Jira issue)/ })).toHaveCount(0);
  await other.close();

  await button('Recheck Jira receipt').click();
  await expect(draft).toContainText('Linked FIX-1');
  await expect(description).toHaveValue('First window draft.');
  const beforeReload = reads.length;
  await jira.open(true);
  await expect(draft).toContainText('Linked FIX-1');
  await expect(review).toHaveCount(0);
  await expect(button('Review retry…')).toHaveCount(0);
  expect(reads.length).toBeGreaterThan(beforeReload);
  expect(creates.map(c => [c.retry, c.body.description])).toEqual([[null, 'First window draft.'], [null, 'Second window draft.']]);
  expect(service.accepted).toBe(1);
  expect(jira.links).toEqual([]);
  await taskEvidence(page, 'jira-one-link-restored', true);
});

test('Jira follow-up links a checked issue after a pending create and waits for the recovery PUT', async ({ page, jira }) => {
  const { service, draft, description, button, review, confirm, confirmAction, links } = jira;
  service.afterCreate = pending('attempt-1');
  service.delayLink = true;
  await jira.open();
  await jira.selectProject();
  await review.click();
  await confirmAction('Create issue');
  await expect(draft).toContainText('Jira may have created an issue in FIX.');
  await expect(draft).toContainText('Check Jira before retrying to avoid a duplicate.');
  await expect(button('Review retry…')).toHaveCount(0);
  await expect(review).toHaveCount(0);
  await taskEvidence(page, 'jira-pending', true);

  const link = button('Link existing issue…');
  await draft.getByLabel('Existing issue key').fill('OTHER-1');
  await expect(link).toBeDisabled();
  await expect(draft).toContainText('Enter an issue key for FIX');
  await draft.getByLabel('Existing issue key').fill('FIX-1');
  await link.click();
  await expect(confirm).toContainText('FIX-1');
  await expect(confirm).toContainText('Jira account: Fixture Jira');
  await confirmAction('Cancel');
  expect(links).toEqual([]);
  await link.click();
  await confirmAction('Link issue');
  await expect.poll(() => links.length).toBe(1);
  expect(links[0]).toEqual({ follow_up_id: jira.id, attempt_id: 'attempt-1', key: 'FIX-1' });
  await expect(draft.getByLabel('Jira account')).toBeDisabled();
  await expect(description).not.toHaveValue(/FIX-1/);
  await expect(draft).not.toContainText('Linked FIX-1');
  jira.slowLink.release();
  await expect(draft).toContainText('Linked FIX-1');
  await expect(draft).toContainText('Editing this draft won’t change the Jira issue.');
  await expect(button('Check issue status')).toBeEnabled();
  expect(service.statusReads).toBe(0);
  await expect(description).toHaveValue(/FIX-1$/);
  await taskEvidence(page, 'jira-linked');
  await jira.open(true);
  await expect(draft).toContainText('Linked FIX-1');
  await expect(review).toHaveCount(0);
  expect(jira.creates).toHaveLength(1);
  expect(links).toHaveLength(1);
});

test('Jira follow-up recovers a lost link reply, updates the same issue via Product and reconciles closure', async ({ page, jira }) => {
  const { service, draft, review, description, button, confirmAction, updates } = jira;
  service.afterCreate = pending('uncertain');
  service.loseLinkReply = true;
  service.issueStatus = 'In progress';
  await jira.open();
  await jira.selectProject();
  await review.click();
  await confirmAction('Create issue');
  await draft.getByLabel('Existing issue key').fill(issue.key);
  await button('Link existing issue…').click();
  await expect(jira.confirm).toContainText(issue.key);
  await confirmAction('Link issue');
  await expect(draft).toContainText('Linked FIX-1');
  await expect(draft).toContainText('Editing this draft won’t change the Jira issue.');
  await description.fill('Local notes only.');
  await button('Check issue status').click();
  await expect(draft).toContainText('Jira status · In progress');
  expect(updates).toEqual([]);

  const product = await page.context().newPage();
  await taskTheme(product);
  await jira.openLinkedStory(product);
  const body = product.locator('.body-wrap .md-body');
  await expect(body).toContainText('Original task description.');
  await product.locator('.desc-edit-btn').click();
  const revised = 'Task checked and ready for closure.';
  await product.locator('.desc-textarea').fill(revised);
  const save = product.locator('.desc-editor').getByRole('button', { name: /^Save to / });
  await save.click();
  const confirm = product.getByRole('dialog');
  for (const text of ['Where: Jira', issue.key, revised, 'Everyone with access']) await expect(confirm).toContainText(text);
  await confirm.getByRole('button', { name: 'Cancel' }).click();
  await expect(confirm).toBeHidden();
  expect(updates).toEqual([]);
  await save.click();
  await confirm.getByRole('button', { name: 'Replace description' }).click();
  await expect(body).toContainText(revised);
  await product.reload();
  await expect(body).toContainText(revised);
  await taskEvidence(product, 'jira-updated-story');
  await product.close();
  expect(updates).toEqual([revised]);

  // The provider now reports closure. A status read must not alter the review.
  service.issueStatus = 'Done';
  await expect(description).toHaveValue('Local notes only.');
  await button('Check issue status').click();
  await expect(draft).toContainText('Jira status · Done');
  await expect(draft).not.toContainText('Jira status · In progress');
  await expect(draft).not.toContainText(revised);
  await taskEvidence(page, 'jira-linked-closed');
  await jira.open(true);
  await expect(draft).toContainText('Linked FIX-1');
  await expect(review).toHaveCount(0);
  await expect(draft).not.toContainText('Jira status · Done');
  expect(service.statusReads).toBe(2);
  expect(jira.links).toEqual([{ follow_up_id: jira.id, attempt_id: 'uncertain', key: issue.key }]);
  expect(jira.creates).toHaveLength(1);
});

test('Jira follow-up replaces a stale link attempt only after another explicit confirmation', async ({ page, jira }) => {
  const { service, draft, description, button, confirmAction, links } = jira;
  service.receipt = pending('outdated', true);
  service.staleLink = true;
  await jira.open();
  await expect(button('Review retry…')).toBeVisible();
  await draft.getByLabel('Existing issue key').fill('FIX-1');
  await button('Link existing issue…').click();
  const before = jira.reads.length;
  await confirmAction('Link issue');
  await expect.poll(() => jira.reads.length).toBeGreaterThan(before);
  await expect(button('Review retry…')).toHaveCount(0);
  await expect(button('Recheck Jira receipt')).toBeEnabled();
  await expect(draft).toContainText('This follow-up changed. Review the current receipt before continuing.');
  await expect(draft).not.toContainText('Check the issue key and your Jira access.');
  await expect(description).not.toHaveValue(/FIX-1/);
  expect(links).toEqual([{ follow_up_id: jira.id, attempt_id: 'outdated', key: 'FIX-1' }]);
  await taskEvidence(page, 'jira-stale-link');

  service.staleLink = false;
  await draft.getByLabel('Existing issue key').fill('FIX-1');
  await button('Link existing issue…').click();
  await confirmAction('Link issue');
  await expect(draft).toContainText('Linked FIX-1');
  expect(links).toHaveLength(2);
  expect(links[1]).toEqual({ follow_up_id: jira.id, attempt_id: 'replacement', key: 'FIX-1' });
  expect(jira.creates).toEqual([]);
});

test('Jira follow-up requires explicit retry consent and resolves a conflict without resending', async ({ page, jira }) => {
  const { service, draft, button, confirm, confirmAction, creates } = jira;
  service.receipt = pending('prior');
  await jira.open();
  await expect(button('Recheck Jira receipt')).toBeEnabled();
  await expect(button('Review retry…')).toHaveCount(0);
  service.receipt = pending('prior', true);
  await button('Recheck Jira receipt').click();
  await expect(draft.getByLabel('Issue type')).toHaveValue('Task');
  await button('Review retry…').click();
  await expect(confirm).toContainText('Jira may have accepted the first request.');
  await expect(confirm).toContainText('Jira account: Fixture Jira');
  await expect(confirm).toContainText('Trying again could create a duplicate.');
  await expect(confirm).toContainText('Review SAST finding');
  await taskEvidence(page, 'jira-retry-consent', true);
  await confirmAction('Cancel');
  expect(creates).toEqual([]);
  await button('Review retry…').click();
  await confirmAction('Retry creation');
  await expect(draft).toContainText('Linked FIX-1');
  expect(creates).toHaveLength(1);
  expect(creates[0]).toMatchObject({ retry: 'prior', body: { project_key: 'FIX', issue_type: 'Task' } });
  await expect(button('Review retry…')).toHaveCount(0);
  expect(jira.links).toEqual([]);
});

test('Jira follow-up ignores a late account reply and blocks creation until a fresh receipt is available', async ({ page, jira }) => {
  const { service, draft, button, description, review, reads } = jira;
  service.slowAccount = true;
  service.receipt = 'unavailable';
  await jira.open();
  const picker = draft.getByLabel('Jira account');
  await picker.selectOption('other');
  await expect.poll(() => reads.includes('other/issues')).toBe(true);
  await expect(review).toHaveCount(0);
  await picker.selectOption(account.id);
  await expect(draft).toContainText('Couldn’t check the Jira receipt.');
  await expect(review).toHaveCount(0);
  await expect(button('Review retry…')).toHaveCount(0);
  await taskEvidence(page, 'jira-receipt-unavailable');
  const original = await description.inputValue();
  await description.fill('Edited synthetic summary');
  jira.slowRead.release();
  await jira.slowReadFinished.wait;
  await expect(draft).toContainText('Couldn’t check the Jira receipt.');
  await expect(draft).not.toContainText('Linked FIX-1');
  service.receipt = { status: 'clear' };
  await button('Recheck Jira receipt').click();
  await jira.selectProject();
  await expect(review).toBeEnabled();
  await expect(picker).toHaveValue(account.id);
  await expect(draft).not.toContainText('Linked FIX-1');
  await expect(description).toHaveValue('Edited synthetic summary');
  expect(original).not.toEqual('Edited synthetic summary');
  expect(reads.filter(path => path === 'acct_fixture/issues').length).toBeGreaterThanOrEqual(2);
  expect(jira.creates).toEqual([]);
  expect(jira.links).toEqual([]);
});

for (const code of [403, 404]) test('Jira follow-up checks issue status only on request and preserves the receipt through a ' + code, async ({ page, jira }) => {
  const { service, draft, button, review, description, reads } = jira;
  service.issueUnavailable = code;
  service.receipt = linked;
  service.issueStatus = 'Done';
  await jira.open();
  const check = button('Check issue status');
  await expect(check).toBeEnabled();
  const original = await description.inputValue();
  async function linkedOnly(expectedReads: number) {
    await expect(draft.getByText('Linked FIX-1', { exact: true })).toHaveCount(1);
    await expect(button('Open in Jira')).toBeVisible();
    await expect(button('Add key to draft')).toBeVisible();
    await expect(review).toHaveCount(0);
    await expect(button('Review retry…')).toHaveCount(0);
    await expect(draft).not.toContainText('Unrelated');
    await expect(description).toHaveValue(original);
    expect(reads).toEqual(['acct_fixture/issues']);
    expect(service.statusReads).toBe(expectedReads);
    expect(jira.creates).toEqual([]);
    expect(jira.links).toEqual([]);
  }

  await linkedOnly(0);
  await expect(draft).not.toContainText('Jira status');
  await check.click();
  await expect(draft).toContainText('Jira status · Done');
  await linkedOnly(1);
  await taskEvidence(page, 'jira-status-done');

  service.issueStatus = null;
  await check.click();
  await expect(draft).toContainText('Jira issue unavailable');
  await expect(draft).toContainText('It may have moved, been deleted or require different permissions.');
  await expect(draft).toContainText('The saved link is unchanged.');
  await expect(draft).not.toContainText('Jira status · Done');
  await linkedOnly(2);
  await taskEvidence(page, 'jira-status-unavailable', true);

  service.issueStatus = 'Reopened';
  await check.click();
  await expect(draft).toContainText('Jira status · Reopened');
  await expect(draft).not.toContainText('Jira issue unavailable');
  await expect(draft).not.toContainText('Jira status · Done');
  await linkedOnly(3);
  await taskEvidence(page, 'jira-status-recovered');
});

test('Jira follow-up rechecks a 409 when another window reserves the issue during review', async ({ page, jira }) => {
  const { service, reads, draft, description, review, button } = jira;
  await jira.open();
  await jira.selectProject();
  await description.fill('Keep this draft while checking the other attempt.');
  await review.click();
  await expect(jira.confirm).toBeVisible();
  // This window already read clear. Simulate the other writer committing a
  // reservation before the user here confirms the original preview.
  const priorReads = reads.length;
  service.receipt = pending('other-window');
  const [response] = await Promise.all([
    page.waitForResponse(r => r.request().method() === 'POST' && r.url().includes('/acct_fixture/issues?')),
    jira.confirmAction('Create issue'),
  ]);
  expect(response.status()).toBe(409);
  await expect(draft).toContainText('Jira may have created an issue in FIX.');
  await expect(draft).toContainText('Check Jira before retrying to avoid a duplicate.');
  await expect(button('Recheck Jira receipt')).toBeEnabled();
  await expect(review).toHaveCount(0);
  await expect(button('Review retry…')).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Create issue', exact: true })).toHaveCount(0);
  await expect(description).toHaveValue('Keep this draft while checking the other attempt.');
  expect(reads.length).toBeGreaterThan(priorReads);
  expect(jira.creates.map(c => c.retry)).toEqual([null]);
  expect(service.accepted).toBe(0);
  expect(jira.links).toEqual([]);
  await taskEvidence(page, 'jira-duplicate-blocked');
});

test('Jira follow-up keeps a pending receipt after the server refuses a key and accepts a correction', async ({ page, jira }) => {
  const { service, draft, description, button, confirmAction, links } = jira;
  service.receipt = pending('attempt-1');
  await jira.open();
  const original = await description.inputValue();
  const key = draft.getByLabel('Existing issue key');
  await key.fill('FIX-999');
  await button('Link existing issue…').click();
  const priorReads = jira.reads.length;
  const [response] = await Promise.all([
    page.waitForResponse(r => r.request().method() === 'PUT' && r.url().endsWith('/acct_fixture/issues')),
    confirmAction('Link issue'),
  ]);
  expect(response.status()).toBe(404);
  await expect(draft).toContainText('Couldn’t confirm the link. Check the issue key and your Jira access.');
  await expect(draft).not.toContainText('This follow-up changed.');
  await expect(draft).toContainText('Jira may have created an issue in FIX.');
  await expect(button('Recheck Jira receipt')).toBeEnabled();
  await expect(draft).not.toContainText('Linked FIX-999');
  await expect(description).toHaveValue(original);
  await expect(jira.review).toHaveCount(0);
  expect(jira.reads.length).toBeGreaterThan(priorReads);
  expect(links).toEqual([{ follow_up_id: jira.id, attempt_id: 'attempt-1', key: 'FIX-999' }]);
  expect(jira.creates).toEqual([]);
  await taskEvidence(page, 'jira-link-refused', true);

  await key.fill('FIX-1');
  await button('Link existing issue…').click();
  await confirmAction('Link issue');
  await expect(draft).toContainText('Linked FIX-1');
  await expect(draft).not.toContainText('Couldn’t confirm the link.');
  await expect(description).toHaveValue(/FIX-1$/);
  await expect(description).not.toHaveValue(/FIX-999/);
  expect(links).toHaveLength(2);
  expect(links[1]).toEqual({ follow_up_id: jira.id, attempt_id: 'attempt-1', key: 'FIX-1' });
  expect(jira.creates).toEqual([]);
});

test('Jira follow-up keeps a pending create blocked after reload before any recovery', async ({ page, jira }) => {
  const { service, draft, button, review, reads } = jira;
  service.afterCreate = pending('attempt-before-reload');
  await jira.open();
  await jira.selectProject();
  await review.click();
  await jira.confirmAction('Create issue');
  async function pendingOnly() {
    await expect(draft).toContainText('Jira may have created an issue in FIX.');
    await expect(draft).toContainText('Check Jira before retrying to avoid a duplicate.');
    await expect(button('Recheck Jira receipt')).toBeEnabled();
    await expect(button('Review retry…')).toHaveCount(0);
    await expect(review).toHaveCount(0);
    expect(jira.creates.map(c => c.retry)).toEqual([null]);
    expect(jira.links).toEqual([]);
  }
  await pendingOnly();
  const priorReads = reads.length;
  await jira.open(true);
  await pendingOnly();
  expect(reads.length).toBeGreaterThan(priorReads);
  await taskEvidence(page, 'jira-pending-restored', true);
});

test('Jira follow-up retries the original body only with approval and restores the successful link', async ({ page, jira }) => {
  const { service, draft, button, confirmAction, review, creates } = jira;
  service.afterCreate = pending('first-attempt');
  await jira.open();
  await jira.selectProject();
  await review.click();
  await confirmAction('Create issue');
  await expect(draft).toContainText('Jira may have created an issue in FIX.');
  await expect(button('Review retry…')).toHaveCount(0);
  expect(service.accepted).toBe(0);

  // The fixture changes eligibility explicitly. The daemon owns the timer.
  service.receipt = pending('first-attempt', true);
  service.createReply = 'created';
  await button('Recheck Jira receipt').click();
  await expect(draft.getByLabel('Issue type')).toHaveValue('Task');
  await button('Review retry…').click();
  await expect(jira.confirm).toContainText('Trying again could create a duplicate.');
  expect(creates).toHaveLength(1);
  await confirmAction('Retry creation');
  await expect(draft).toContainText('Created FIX-1');
  await expect(draft).toContainText('Editing this draft won’t change the Jira issue.');
  await expect(button('Check issue status')).toBeEnabled();
  expect(service.statusReads).toBe(0);
  await expect(jira.description).toHaveValue(/FIX-1$/);
  expect(creates.map(c => c.retry)).toEqual([null, 'first-attempt']);
  expect(creates[1].body).toEqual(creates[0].body);
  expect(service.accepted).toBe(1);
  await taskEvidence(page, 'jira-retry-created');
  await jira.open(true);
  await expect(draft).toContainText('Linked FIX-1');
  await expect(review).toHaveCount(0);
  expect(creates).toHaveLength(2);
  expect(jira.links).toEqual([]);
});

test('Jira follow-up preserves the draft and blocks writes when the receipt connection is refused', async ({ page, jira }) => {
  const { service, button, draft, description, reads, review } = jira;
  service.receipt = 'refused';
  await jira.open();
  await expect(draft).toContainText('Couldn’t check the Jira receipt.');
  await description.fill('Preserve edits through a refused read.');
  await expect(review).toHaveCount(0);
  await expect(button('Review retry…')).toHaveCount(0);
  await expect(button('Link existing issue…')).toHaveCount(0);
  await taskEvidence(page, 'jira-receipt-refused');
  const priorReads = reads.length;
  expect(priorReads).toBeGreaterThan(0);
  service.receipt = { status: 'clear' };
  await button('Recheck Jira receipt').click();
  await jira.selectProject();
  await expect(review).toBeEnabled();
  await expect(draft).not.toContainText('Couldn’t check the Jira receipt.');
  await expect(description).toHaveValue('Preserve edits through a refused read.');
  expect(reads.length).toBeGreaterThan(priorReads);
  expect(jira.creates).toEqual([]);
  expect(jira.links).toEqual([]);
});

test('Jira follow-up allows correction after a 400 only after rechecking the clear receipt', async ({ page, jira }) => {
  const { service, button, draft, description, review, confirmAction, creates, reads } = jira;
  service.createReply = 'invalid';
  await jira.open();
  await jira.selectProject();
  const original = await description.inputValue();
  await review.click();
  const priorReads = reads.length;
  const [response] = await Promise.all([
    page.waitForResponse(r => r.request().method() === 'POST' && r.url().includes('/acct_fixture/issues?')),
    confirmAction('Create issue'),
  ]);
  expect(response.status()).toBe(400);
  await expect(draft).toContainText('Required fields missing · Squad');
  await expect(draft).not.toContainText('customfield_1');
  await expect(draft).not.toContainText('Required · Title');
  await expect(review).toBeDisabled();
  await expect(draft).not.toContainText('pass them in the request');
  await expect(draft).not.toContainText('Check Jira before retrying');
  await expect(draft).not.toContainText('Jira may have created');
  await expect(button('Review retry…')).toHaveCount(0);
  await expect(description).toHaveValue(original);
  expect(reads.length).toBeGreaterThan(priorReads);
  expect(creates).toHaveLength(1);
  expect(service.accepted).toBe(0);
  await taskEvidence(page, 'jira-required-fields', true);

  service.fields.Task = { ...optional, additional_required: ['Squad'] };
  await button('Recheck fields').click();
  await expect(draft).toContainText('Complete these fields in Jira');
  await expect(review).toBeDisabled();
  await expect(description).toHaveValue(original);

  service.createReply = 'created';
  await draft.getByLabel('Issue type').selectOption('Bug');
  await review.click();
  await expect(jira.confirm).toContainText('Create a Bug in FIX');
  expect(creates).toHaveLength(1);
  await confirmAction('Create issue');
  await expect(draft).toContainText('Created FIX-1');
  expect(creates.map(c => c.retry)).toEqual([null, null]);
  expect(creates[1].body).toEqual({ ...creates[0].body, issue_type: 'Bug' });
  expect(service.accepted).toBe(1);
  expect(jira.links).toEqual([]);
});

test('Jira follow-up requires a nonblank description without resending edits for field checks', async ({ page, jira }) => {
  const { service, description, draft, fieldReads, review } = jira;
  service.fields.Task = { ...optional, description_required: true };
  await jira.open();
  await jira.selectProject();
  await expect(draft).toContainText('Required · Title and description');
  await description.fill('');
  await expect(draft).toContainText('Add a description to continue.');
  await expect(review).toBeDisabled();
  await taskEvidence(page, 'jira-fields-required', true);
  await description.fill('   ');
  await expect(review).toBeDisabled();
  await description.fill('A short description for this review.');
  await expect(draft).not.toContainText('Add a description to continue.');
  await review.click();
  await expect(jira.confirm).toContainText('A short description for this review.');
  await jira.confirmAction('Cancel');
  expect(fieldReads).toEqual(['Task']);
  expect(jira.creates).toEqual([]);
});

test('Jira follow-up lists additional required fields before review and clears them on type change', async ({ page, jira }) => {
  const { service, draft, review } = jira;
  service.fields.Task = { ...optional, additional_required: ['Squad', 'Release lane'] };
  await jira.open();
  await jira.selectProject();
  await expect(draft).toContainText('Complete these fields in Jira');
  for (const name of ['Squad', 'Release lane']) await expect(draft.getByText(name, { exact: true })).toBeVisible();
  await expect(review).toBeDisabled();
  await taskEvidence(page, 'jira-fields-extra', true);
  await draft.getByLabel('Issue type').selectOption('Bug');
  await expect(review).toBeEnabled();
  await expect(draft).not.toContainText('Complete these fields in Jira');
  await expect(draft).not.toContainText('Release lane');
  expect(jira.fieldReads).toEqual(['Task', 'Bug']);
  expect(jira.creates).toEqual([]);
});

test('Jira follow-up preserves unsupported descriptions until the user clears them', async ({ page, jira }) => {
  const { service, description, draft, review } = jira;
  service.fields.Task = { ...optional, description_allowed: false };
  await jira.open();
  await description.fill('Keep this text until I clear it.');
  await jira.selectProject();
  await expect(draft).toContainText('This issue type does not accept a description.');
  await expect(description).toHaveValue('Keep this text until I clear it.');
  await expect(review).toBeDisabled();
  await taskEvidence(page, 'jira-fields-unsupported');
  await description.fill('');
  await expect(review).toBeEnabled();
  await expect(draft).not.toContainText('This issue type does not accept a description.');
  await review.click();
  await expect(jira.confirm).not.toContainText('Keep this text until I clear it.');
  await jira.confirmAction('Cancel');
  expect(jira.creates).toEqual([]);
});

for (const reply of ['unavailable', 'legacy'] as const) {
  test('Jira follow-up keeps confirmed submit available with ' + reply + ' field metadata', async ({ page, jira }) => {
    const { service, draft, description, review, creates } = jira;
    service.fields.Task = reply;
    service.createReply = 'created';
    await jira.open();
    await jira.selectProject();
    await expect(draft).toContainText('Jira will check required fields when you submit.');
    await expect(review).toBeEnabled();
    await taskEvidence(page, 'jira-fields-' + reply);
    const original = await description.inputValue();
    await review.click();
    await expect(jira.confirm).toContainText('Create a Task in FIX');
    expect(creates).toEqual([]);
    await jira.confirmAction('Create issue');
    await expect(draft).toContainText('Created FIX-1');
    expect(jira.fieldReads).toEqual(['Task']);
    expect(creates).toHaveLength(1);
    expect(creates[0]).toMatchObject({ retry: null, body: {
      project_key: 'FIX', issue_type: 'Task', description: original.trim(),
    } });
    expect(service.accepted).toBe(1);
  });
}

test('Jira follow-up rechecks fields without sending the draft and applies the recovered requirements', async ({ jira }) => {
  const { service, draft, review, description } = jira;
  service.fields.Task = 'unavailable';
  await jira.open();
  await jira.selectProject();
  await expect(draft).toContainText('Jira will check required fields when you submit.');
  await description.fill('');
  await expect(review).toBeEnabled();
  service.fields.Task = { ...optional, description_required: true };
  await jira.button('Recheck fields').click();
  await expect(draft).toContainText('Add a description to continue.');
  await expect(review).toBeDisabled();
  await expect(draft).not.toContainText('Jira will check required fields when you submit.');
  expect(jira.fieldReads).toEqual(['Task', 'Task']);
  expect(jira.creates).toEqual([]);
});

test('Jira follow-up ignores late field requirements after selecting another issue type', async ({ page, jira }) => {
  const { service, draft, review, fieldReads } = jira;
  service.delayTaskFields = true;
  service.fields.Task = { ...optional, additional_required: ['Stale field'] };
  await jira.open();
  await jira.selectProject();
  await expect.poll(() => fieldReads).toEqual(['Task']);
  await expect(draft).toContainText('Checking Jira fields…');
  await expect(review).toBeDisabled();
  const kind = draft.getByLabel('Issue type');
  await kind.selectOption('Bug');
  await expect(review).toBeEnabled();
  await expect(draft.getByText('Required · Title', { exact: true })).toBeVisible();
  jira.slowFields.release();
  await jira.slowFieldsFinished.wait;
  await expect(kind).toHaveValue('Bug');
  await expect(review).toBeEnabled();
  await expect(draft).not.toContainText('Stale field');
  await review.click();
  await expect(jira.confirm).toContainText('Create a Bug in FIX');
  await jira.confirmAction('Cancel');
  await expect(review).toBeEnabled();
  await taskEvidence(page, 'jira-fields-current-type');
  expect(fieldReads).toEqual(['Task', 'Bug']);
  expect(jira.creates).toEqual([]);
});

test('Jira follow-up checks fields on retry while keeping recovery independent of create requirements', async ({ page, jira }) => {
  const { service, draft, button } = jira;
  service.receipt = pending('prior', true);
  service.fields.Task = { ...optional, additional_required: ['Squad'] };
  await jira.open();
  await expect(draft).toContainText('Complete these fields in Jira');
  await expect(button('Review retry…')).toBeDisabled();
  await draft.getByLabel('Existing issue key').fill('FIX-1');
  await expect(button('Link existing issue…')).toBeEnabled();
  await taskEvidence(page, 'jira-fields-retry', true);
  await draft.getByLabel('Issue type').selectOption('Bug');
  await button('Review retry…').click();
  await expect(jira.confirm).toContainText('Trying again could create a duplicate.');
  await expect(jira.confirm).toContainText('Create a Bug in FIX');
  await jira.confirmAction('Cancel');
  expect(jira.fieldReads).toEqual(['Task', 'Bug']);
  expect(jira.creates).toEqual([]);
  expect(jira.links).toEqual([]);
});

for (const via of ['same dialog', 'Home and Back', 'reload', 'different tracker']) {
  test('Jira follow-up keeps receipt scope visible after a lost response via ' + via, async ({ page, jira }) => {
    const { service, draft, button, review, reads, confirm, confirmAction, creates, links } = jira;
    const picker = draft.getByLabel('Jira account');
    const reminder = 'Otto checks each Jira account separately.';
    const observed = 'An earlier attempt with Fixture Jira may have created an issue here.';
    const pendingOnly = async () => {
      await expect(draft).toContainText('Jira may have created an issue in FIX.');
      await expect(button('Recheck Jira receipt')).toBeEnabled();
      await expect(button('Review retry…')).toHaveCount(0);
      await expect(review).toHaveCount(0);
    };
    service.secondSite = via === 'different tracker' ? 'https://another.example.invalid' : account.base_url + '/';
    service.afterCreate = pending('reserved');
    await jira.open();
    await expect(draft).toContainText(reminder);
    await picker.selectOption(account.id);
    await jira.selectProject();
    await review.click();
    await confirmAction('Create issue');
    await pendingOnly();
    const baseline = ['acct_fixture/issues', 'acct_fixture/issues'];
    expect(reads).toEqual(baseline);
    if (via === 'Home and Back' || via === 'reload') {
      if (via === 'reload') await jira.open(true);
      else {
        const start = await page.evaluate(() => performance.timeOrigin);
        await page.keyboard.press('Escape');
        await expect(draft).toBeHidden();
        await page.goto('/#/home');
        await expect(page.getByRole('region', { name: 'Home dashboard' })).toBeVisible();
        await page.goBack();
        await expect(page).toHaveURL(/#\/ide\/security$/);
        await jira.showJira();
        expect(await page.evaluate(() => performance.timeOrigin)).toBe(start);
      }
      await expect(picker).toHaveValue('');
      await expect(draft).toContainText(reminder);
      await expect(draft).not.toContainText(observed);
      expect(reads).toEqual(baseline);
      await taskEvidence(page, 'account-reminder');
    }

    await picker.selectOption('other');
    await jira.selectProject();
    await expect(review).toBeEnabled();
    expect(reads).toEqual([...baseline, 'other/issues']);
    const warning = via === 'same dialog' ? observed : reminder;
    if (via !== 'different tracker') await expect(draft).toContainText(warning);
    else await expect(draft).not.toContainText('earlier attempt');
    await taskEvidence(page, 'other-account-review');
    await review.click();
    await expect(confirm).toContainText('Jira account: Other Jira');
    await expect(confirm).toContainText('Create a Task in FIX on ' + service.secondSite);
    if (via !== 'different tracker') {
      await expect(confirm).toContainText(warning);
      await expect(confirm).toContainText('avoid a duplicate');
    } else {
      await expect(confirm).not.toContainText('Fixture Jira');
      await expect(confirm).not.toContainText('duplicate');
    }
    await taskEvidence(page, 'other-account-confirm', true);
    await confirmAction('Cancel');
    await picker.selectOption(account.id);
    await pendingOnly();
    expect(reads).toEqual([...baseline, 'other/issues', 'acct_fixture/issues']);
    expect(creates.map(c => c.retry)).toEqual([null]);
    expect(links).toEqual([]);
    expect(service.statusReads).toBe(0);
  });
}

test('Review history retains both draft references after reload and checks status only on request', async ({ page, jira }) => {
  const { draft, description, service, button } = jira;
  const job = 'team/fixture/main';
  const controller = { id: 'jk_fixture', name: 'Fixture CI', base_url: 'https://ci.example.invalid', workspace_id: null };
  const ciRequests: string[] = [];
  await page.route('**/api/v1/jenkins/**', async route => {
    const req = route.request();
    const { pathname, searchParams } = new URL(req.url());
    const path = pathname.slice('/api/v1/jenkins/'.length);
    ciRequests.push(req.method() + ' ' + path);
    if (req.method() !== 'GET') return route.abort();
    if (path === 'controllers') return route.fulfill({ json: [controller] });
    if (path === 'controllers/jk_fixture') return route.fulfill({ json: controller });
    if (path === 'controllers/jk_fixture/build') {
      expect(Object.fromEntries(searchParams)).toEqual({ job, number: '42', mode: 'header', fresh: '1', tests: 'none' });
      return route.fulfill({ json: { detail: { number: 42, building: false, result: 'UNSTABLE' } } });
    }
    if (path !== 'controllers/jk_fixture/job') return route.abort();
    expect([...searchParams]).toEqual([['job', job]]);
    return route.fulfill({ json: { builds: [{
      number: 42, building: false, result: 'SUCCESS', timestamp: Date.parse('2026-12-14T08:30:00Z'), duration_ms: 12000,
    }] } });
  });

  service.receipt = linked;
  service.issueUnavailable = 403;
  await jira.open();
  await button('Add key to draft').click();
  await expect(description).toHaveValue(/FIX-1$/);
  await button('Add Jenkins build').click();
  await draft.getByLabel('Job path').fill(job);
  await button('Look up builds').click();
  await draft.getByRole('button', { name: /Add #42 · SUCCESS/ }).click();
  await expect(description).toHaveValue(/FIX-1[\s\S]*team\/fixture\/main #42 · SUCCESS/);
  await expect(draft).toContainText('Link available in Review history for this tab.');
  await button('Close').click();
  await page.getByRole('button', { name: 'Discard', exact: true }).click();
  await expect(draft).toBeHidden();

  // Discarding the local draft keeps the references, never the provider status.
  await page.reload();
  const row = page.getByTestId('ide-security-page').getByTestId('security-finding-group').first();
  await expect(row.locator('.sec-row-toggle')).toHaveCSS('display', 'grid', { timeout: 20_000 });
  const show = row.getByRole('button', { name: 'Show details' });
  if (await show.count()) await show.click();
  await row.getByRole('button', { name: 'Review history', exact: true }).click();
  const history = page.getByRole('dialog', { name: 'Review history' });
  const work = history.getByRole('group', { name: 'Linked work' });
  const check = work.getByRole('button', { name: 'Check issue status' });
  await expect(work).toContainText(issue.key);
  await expect(work).toContainText('Jenkins #42 · ' + job);
  await expect(work).not.toContainText('SUCCESS');
  await expect(work).toContainText('Build status not checked');
  await expect(check).toBeEnabled();
  expect(service.statusReads).toBe(0);
  await check.click();
  await expect(work).toContainText('Jira issue unavailable');
  await expect(work).toContainText('The saved link is unchanged.');
  await expect(work).not.toContainText('Unrelated error text');
  expect(service.statusReads).toBe(1);
  service.issueStatus = 'Ready for review';
  await check.click();
  await expect(work).toContainText('Jira status · Ready for review');
  await expect(work).not.toContainText('Jira issue unavailable');
  await expect(work).not.toContainText('Unrelated');
  await expect(work).toContainText(issue.key);
  await expect(work).toContainText('Jenkins #42 · ' + job);
  expect(ciRequests).toEqual(['GET controllers', 'GET controllers/jk_fixture/job']);
  await work.getByRole('button', { name: 'Check build status' }).click();
  await expect(work).toContainText('UNSTABLE · Checked');
  await expect(work).toContainText('Jira status · Ready for review');
  await taskEvidence(page, 'review-linked-work', true);

  // A coincident key in a different account must neither navigate nor reveal
  // the title. Only an explicit second attempt can use the matching story.
  const workspace = await page.evaluate(() => localStorage.getItem('otto_workspace'));
  expect(workspace).toBeTruthy();
  const body = 'Fixture story linked to ' + issue.key;
  const title = 'Selected Jira follow-up';
  const { ctx, base } = await apiCtx();
  const detail = await (async () => {
    try {
      const response = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/product/drafts', {
        data: { title, body_md: body },
      });
      await expect(response).toBeOK();
      return await response.json();
    } finally { await ctx.dispose(); }
  })();
  const story = { ...detail.story, source_kind: 'jira', account_id: account.id, source_key: issue.key, url: issue.url };
  const unrelated = { ...story, id: 'other-story', title: 'Unrelated account title', account_id: 'other' };
  let available = false;
  await page.route('**/api/v1/workspaces/' + workspace + '/product/stories', route =>
    route.fulfill({ json: [available ? story : unrelated] }));
  await page.route('**/product/stories/' + story.id, route => route.fulfill({ json: {
    ...detail, story, source: { ...detail.source, body_md: body },
  } }));
  const url = '**/api/v1/issue/' + account.id + '/' + issue.key + '/';
  await page.route(url + 'full', route => route.fulfill({ json: {
    ...issue, id: '1', summary: title, status: service.issueStatus, issue_type: 'Task', description_md: body,
    priority: 'High', labels: [], fields: [], comments: [], history: [], attachments: [], links: [],
  } }));
  await page.route(url + 'editmeta', route => route.fulfill({ json: [] }));
  await page.route(url + 'devstatus**', route => route.fulfill({ json: { branches: [], commits: [], pull_requests: [] } }));
  const openStory = work.getByRole('button', { name: 'Open story' });
  const reportId = await work.locator('bdi').first().innerText();
  await openStory.click();
  await expect(work).toContainText('No single matching Jira story is available');
  await expect(page).toHaveURL(/#\/ide\/security$/);
  await expect(history).not.toContainText(unrelated.title);
  available = true;
  await openStory.click();
  await expect(page).toHaveURL(url => url.hash === '#/product/' + story.id);
  await expect(page.locator('.body-wrap .md-body')).toContainText(body);
  await expect(page.locator('body')).not.toContainText(unrelated.title);
  const back = page.getByRole('button', { name: 'Back to report' });
  await expect(back).toBeVisible();
  await taskEvidence(page, 'linked-jira-story');
  await back.click();
  await expect(page).toHaveURL(/#\/ide\/security$/);
  const target = row.locator('[data-return-here]');
  await expect(target.locator('.sec-location')).toContainText('sample.txt:1');
  await expect(target.locator('.sec-location')).toBeFocused();
  await target.getByRole('button', { name: 'Review history', exact: true }).click();
  await expect(work).toContainText('Report ' + reportId);
  await expect(work).toContainText(issue.key);
  await expect(work).toContainText('Jenkins #42 · ' + job);
  await expect(work).toContainText('Build status not checked');
  await expect(work).not.toContainText('Ready for review');
  expect(service.statusReads).toBe(2);
  expect(jira.reads).toEqual(['acct_fixture/issues']);
  expect(ciRequests).toEqual(['GET controllers', 'GET controllers/jk_fixture/job',
    'GET controllers/jk_fixture', 'GET controllers/jk_fixture/build']);
  expect([...jira.creates, ...jira.links, ...jira.updates]).toEqual([]);
});
