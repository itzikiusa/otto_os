import { test, expect, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// Threads inside a thread on a phone (MOCK mode — mock-runtime.ts): the
// "Ask another agent" button is reachable in the composer, a child's finished
// turn shows in its parent as one line with Open, Open shows the child in
// place with a "‹ parent" chip that leads back, and nothing scrolls sideways.

type Hooks = {
  seed: (row: Record<string, unknown>) => string;
  say: (sid: string, texts: string[]) => void;
  childDone: (sid: string, line: string) => void;
};

test.beforeEach(async ({ page }, ti) => {
  test.skip(!/^(iphone|android)/.test(ti.project.name), 'phones only');
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
  });
});

async function seed(page: Page): Promise<void> {
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: Hooks }).__mockRuntime?.seed === 'function');
  await page.evaluate(() => {
    const m = (window as unknown as { __mockRuntime: Hooks }).__mockRuntime;
    m.seed({ id: 'rt_ph_lead', title: 'Plan the release', provider: 'claude', last_active_at: '2026-11-12T10:09:00Z' });
    m.seed({ id: 'rt_ph_kid', title: 'Check the changelog', provider: 'codex', parent_id: 'rt_ph_lead', last_active_at: '2026-11-12T10:08:00Z', last_turn_status: 'completed', meta: { child_of: { id: 'rt_ph_lead', by: 'person' } } });
    m.say('rt_ph_lead', ['Here is the release plan.']);
    m.say('rt_ph_kid', ['The changelog misses two fixes.']);
    location.hash = '#/threads/rt_ph_lead';
  });
}

test('a child thread on a phone: its row in the parent, Open, and back', async ({ page }) => {
  await seed(page);
  const lead = page.getByTestId('runtime-thread-rt_ph_lead');
  await expect(lead).toBeVisible({ timeout: 15_000 });
  await expectFullyInViewport(page, lead.getByTestId('runtime-ask-agent'));

  await page.evaluate(() => (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.childDone('rt_ph_kid', 'The changelog misses two fixes.'));
  // Its start is not in this timeline: the finished notice draws its row.
  const row = lead.getByTestId('runtime-child-row-rt_ph_kid');
  await expect(row).toContainText('Done');
  await row.locator('button[aria-expanded]').tap();
  await expect(lead.getByTestId('runtime-child-answer-rt_ph_kid')).toContainText('The changelog misses two fixes.');
  await expectNoHorizontalOverflow(page);

  await row.getByTestId('runtime-item-open').tap();
  await expect(page.getByTestId('runtime-thread-rt_ph_kid')).toBeVisible();
  const back = page.getByTestId('threads-back-to-parent');
  await expect(page.getByTestId('runtime-subagent-of').first()).toContainText('Subagent of Plan the release');
  await expectFullyInViewport(page, back);
  await expectNoHorizontalOverflow(page);

  await back.tap();
  await expect(page.getByTestId('runtime-thread-rt_ph_lead')).toBeVisible();
  await expect(lead.getByTestId('runtime-child-answer-rt_ph_kid')).toBeVisible();

  const strip = page.getByTestId('thread-pane-rt_ph_lead').getByRole('region', { name: 'Delegated work' });
  const external = strip.getByRole('button', { name: /Check the changelog.*External · Codex.*Done/ });
  await expectFullyInViewport(page, external);
  await external.tap();
  await expect(page.getByTestId('thread-pane-rt_ph_kid')).toBeVisible();
  await expect(back).toHaveText('Back to Plan the release');
  await expectNoHorizontalOverflow(page);
  await back.tap();
  await expect(lead).toBeVisible();
});

test('Ask another agent opens its agent menu on a phone', async ({ page }) => {
  await seed(page);
  const lead = page.getByTestId('runtime-thread-rt_ph_lead');
  await expect(lead).toBeVisible({ timeout: 15_000 });
  await lead.getByTestId('runtime-ask-agent').click();
  const picker = page.getByTestId('model-picker');
  await expect(picker).toBeVisible();
  await expectFullyInViewport(page, picker);
  await picker.getByTestId('model-picker-provider-codex').click();
  await picker.getByRole('option', { name: 'Default model', exact: true }).click();
  await expect(lead.getByTestId('runtime-ask-targets')).toContainText('Codex');
  await expectNoHorizontalOverflow(page);
});
