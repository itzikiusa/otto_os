import { test, expect } from '@playwright/test';
import type { RuntimeSession, Session } from '../src/lib/api/types';

type RuntimeFixtures = { seed: (row: Partial<RuntimeSession>) => void; approval: (id: string, command: string) => void };

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
  });
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: RuntimeFixtures }).__mockRuntime?.seed === 'function');
});

test('delegated sessions open from the sidebar and conversation, return to the parent and split beside it', async ({ page }) => {
  await page.evaluate(() => {
    const { seed } = (window as unknown as { __mockRuntime: RuntimeFixtures }).__mockRuntime;
    seed({
      id: 'rt_delegate_lead', title: 'Release lead', provider: 'claude',
      background_tasks: [{ id: 'native-notes', kind: 'agent', label: 'Check the release notes', started_at: new Date().toISOString() }],
    });
    seed({ id: 'rt_delegate_codex', title: 'Check migrations', provider: 'codex', parent_id: 'rt_delegate_lead', status: 'working' });
    seed({ id: 'rt_delegate_claude', title: 'Review notes', provider: 'claude', meta: { delegated_by: 'rt_delegate_lead' }, last_turn_status: 'failed' });
    seed({ id: 'rt_delegate_closed', title: 'Write docs', provider: 'codex', status: 'closed', last_turn_status: 'completed', meta: { root_session_id: 'rt_delegate_lead' } });
    location.hash = '#/threads/rt_delegate_lead';
  });

  const parent = page.getByTestId('thread-pane-rt_delegate_lead');
  const child = page.getByTestId('thread-pane-rt_delegate_codex');
  const sidebar = page.getByTestId('threads-sidebar');
  const fold = sidebar.getByTestId('thread-family-fold-rt_delegate_lead');
  const codexRow = sidebar.getByTestId('thread-row-rt_delegate_codex');
  const claudeRow = sidebar.getByTestId('thread-row-rt_delegate_claude');
  await fold.click();
  await expect(codexRow).toHaveAttribute('data-child-kind', 'external');
  await expect(codexRow.getByTitle('External Codex session', { exact: true })).toHaveText('Codex');
  await expect(claudeRow.getByTitle('External Claude Code session', { exact: true })).toHaveText('Session');
  expect(await codexRow.evaluate((row) => getComputedStyle(row, '::before').borderInlineStartStyle)).toBe('solid');
  await codexRow.getByRole('button', { name: /Check migrations.*Codex/ }).click();
  await expect(child).toBeVisible();
  await child.getByRole('button', { name: 'Back to Release lead' }).click();

  const strip = parent.getByRole('region', { name: 'Delegated work' });
  const disclosure = strip.getByRole('button', { name: 'Delegated work 4' });
  const codex = strip.getByTestId('thread-strip-external-rt_delegate_codex');
  const claude = strip.getByTestId('thread-strip-external-rt_delegate_claude');
  const done = strip.getByTestId('thread-strip-external-rt_delegate_closed');
  await expect(strip.getByRole('button', { name: /Check the release notes.*Internal · Subagent.*Working/ })).toBeVisible();
  await expect(codex).toContainText('External · Codex');
  await expect(codex).toContainText('Working');
  await page.evaluate(() => {
    (window as unknown as { __mockRuntime: RuntimeFixtures }).__mockRuntime.approval('rt_delegate_codex', 'npm test');
  });
  await expect(codex).toContainText('Needs you');
  await expect(claude).toContainText('External · Claude Code');
  await expect(claude).toContainText('Failed');
  await expect(done).toContainText('Done');
  await disclosure.click();
  await expect(disclosure).toHaveAttribute('aria-expanded', 'false');
  await expect(codex).toBeHidden();
  await disclosure.press('Enter');
  await expect(codex).toBeVisible();

  await fold.click();
  await expect(codexRow).toHaveCount(0);
  await codex.click();
  await expect(child).toBeVisible();
  await expect(codexRow).toBeVisible();
  await child.getByRole('button', { name: 'Back to Release lead' }).click();
  await expect(codex).toContainText('Needs you');
  await done.click();
  const archived = page.getByTestId('thread-pane-rt_delegate_closed');
  await expect(archived.getByTestId('runtime-thread-rt_delegate_closed')).toBeVisible();
  await archived.getByRole('button', { name: 'Back to Release lead' }).click();

  await strip.getByRole('button', { name: 'Open Check migrations beside' }).click();
  await expect(parent).toBeVisible();
  await expect(child).toBeVisible();
  await child.getByTestId('pane-close-rt_delegate_codex').click();
  await codexRow.hover();
  await codexRow.getByTestId('thread-split-rt_delegate_codex').click();
  await expect(parent).toBeVisible();
  await expect(child).toBeVisible();
});

test('a legacy conversation links to a delegated session and back', async ({ page }) => {
  const { parentId, childId } = await page.evaluate(async () => {
    const clientUrl = '/src/lib/api/client.ts';
    const { api } = await import(clientUrl) as typeof import('../src/lib/api/client');
    const parent = await api.post<Session>('/workspaces/wsp_otto/sessions', {
      title: 'Legacy lead', provider: 'claude', meta: { surface: 'threads' },
    });
    const child = await api.post<Session>('/workspaces/wsp_otto/sessions', {
      title: 'Legacy worker', provider: 'codex', meta: { surface: 'threads', delegated_by: parent.id },
    });
    location.hash = `#/threads/${parent.id}`;
    return { parentId: parent.id, childId: child.id };
  });
  const parent = page.getByTestId(`thread-pane-${parentId}`);
  const child = page.getByTestId(`thread-pane-${childId}`);
  await parent.getByRole('button', { name: /Legacy worker.*External · Codex/ }).click();
  await expect(child).toBeVisible();
  await child.getByRole('button', { name: 'Back to Legacy lead' }).click();
  await expect(parent).toBeVisible();
});
