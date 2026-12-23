import { test, expect } from '@playwright/test';

// Personal-agent autonomy (modes, goals, rules) + the memory inspector, mounted
// in a fixture page against routed APIs — no daemon needed.

test('autonomy: proactive budget, goals and rules save as you go; enforced rules are labelled', async ({ page }) => {
  let saved = {
    proactive: { enabled: false, runs_per_day: 4, max_minutes: 15 },
    goals: [] as { id: string; text: string; enabled: boolean; last_run_at: string | null }[],
    rules: [] as { id: string; text: string; enforce: { kind: string; terms: string[] } | null }[],
    primary: false,
  };
  const bodies: Record<string, unknown>[] = [];
  await page.addInitScript(() => { localStorage.setItem('otto_base', location.origin); localStorage.setItem('otto_token', 'fixture'); });
  await page.route('**/api/v1/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/autonomy')) {
      if (route.request().method() === 'PUT') {
        const body = route.request().postDataJSON();
        bodies.push(body);
        // Partial, like the daemon: a section left out keeps its saved value.
        saved = {
          proactive: body.proactive ?? saved.proactive,
          goals: !body.goals ? saved.goals : body.goals.map((g: { id?: string; text: string; enabled?: boolean }, i: number) => ({ id: g.id ?? `g${i}`, text: g.text, enabled: g.enabled ?? true, last_run_at: null })),
          rules: !body.rules ? saved.rules : body.rules.map((r: { id?: string; text: string }, i: number) => ({
            id: r.id ?? `r${i}`,
            text: r.text,
            enforce: /ask before/i.test(r.text) && /prod/i.test(r.text) ? { kind: 'approval', terms: ['prod'] } : null,
          })),
          primary: body.primary ?? saved.primary,
        };
      }
      return route.fulfill({ json: saved });
    }
    return route.fulfill({ json: [] });
  });
  await page.goto('/e2e/fixtures/personal-autonomy.html');
  await expect(page.getByRole('heading', { name: 'Background work' })).toBeVisible();
  await expect(page.getByText('never send or change anything')).toBeVisible();
  await expect(page.getByText('Account, credential and sharing actions always ask you first')).toBeVisible();
  // No Save button: every change saves on its own, like the tone select.
  await expect(page.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0);
  await page.getByLabel('Work on these goals in the background').check();
  await page.getByLabel('At most, runs a day').fill('6');
  await page.getByLabel('At most, runs a day').press('Tab');
  await page.getByRole('button', { name: 'Add goal' }).click();
  await page.getByLabel('Goal', { exact: true }).fill('Watch release CI');
  await page.keyboard.press('Tab'); // leaving the field saves it
  await page.getByRole('button', { name: 'Add rule' }).click();
  await page.getByLabel('Rule', { exact: true }).fill('Ask before touching prod');
  await page.keyboard.press('Tab');
  await expect(page.getByText('Enforced: asks you before actions mentioning “prod”')).toBeVisible();
  expect(saved).toMatchObject({
    proactive: { enabled: true, runs_per_day: 6 }, goals: [{ text: 'Watch release CI' }], rules: [{ text: 'Ask before touching prod' }],
  });
  // Each save sends only the section that changed.
  expect([...new Set(bodies.map((body) => Object.keys(body).join()))]).toEqual(['proactive', 'goals', 'rules']);
  await expect(page.getByText('Saved', { exact: true })).toBeVisible();
  // Read-only viewers see the settings but can't change them.
  await page.goto('/e2e/fixtures/personal-autonomy.html?viewer');
  await expect(page.getByLabel('Work on these goals in the background')).toBeDisabled();
  await expect(page.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0);
});

test('memory inspector: sources, filter, edit and forget are content-checked', async ({ page }) => {
  let doc = '# Scout\n- [slack] Dana owns billing\n- [run] CI flaky on mac\n- Prefers short summaries\n';
  let version = 'v1';
  const parse = () => doc.split('\n').flatMap((raw, line) => {
    const m = /^- (?:\[(\w+)\] )?(.*)$/.exec(raw);
    return m ? [{ line, raw, text: m[2], source: m[1] ?? 'notes', section: 'Scout' }] : [];
  });
  const edits: unknown[] = [];
  await page.addInitScript(() => { localStorage.setItem('otto_base', location.origin); localStorage.setItem('otto_token', 'fixture'); });
  await page.route('**/api/v1/**', async (route) => {
    const url = new URL(route.request().url());
    if (url.pathname.endsWith('/memories/edit')) {
      const body = route.request().postDataJSON();
      edits.push(body);
      if (body.version !== version) return route.fulfill({ status: 409, json: { code: 'conflict', message: 'changed' } });
      const lines = doc.split('\n');
      if (body.text === null) lines.splice(body.line, 1);
      else lines[body.line] = body.raw.replace(/\] .*$/, `] ${body.text}`);
      doc = lines.join('\n');
      version = 'v2';
    }
    if (url.pathname.includes('/memories')) return route.fulfill({ json: { version, exists: true, path: '/x/memory/notes.md', items: parse() } });
    return route.fulfill({ json: [] });
  });
  await page.goto('/e2e/fixtures/personal-autonomy.html?view=memory');
  await expect(page.getByText('Dana owns billing')).toBeVisible();
  await expect(page.getByRole('group', { name: 'Filter by source' })).toBeVisible();
  await page.getByRole('button', { name: 'Slack', exact: true }).click();
  await expect(page.getByText('CI flaky on mac')).toHaveCount(0);
  await page.getByRole('button', { name: 'All', exact: true }).click();
  await page.getByRole('button', { name: 'Edit memory' }).first().click();
  await page.getByLabel('Memory text').fill('Dana owns payments');
  await page.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(page.getByText('Dana owns payments')).toBeVisible();
  await page.getByRole('button', { name: 'Forget memory' }).nth(1).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Forget' }).click();
  await expect(page.getByText('CI flaky on mac')).toHaveCount(0);
  expect(edits).toHaveLength(2);
  expect(edits[1]).toMatchObject({ raw: '- [run] CI flaky on mac', text: null });
});

test('autonomy draft blocks navigation through pending and failed saves', async ({ page }) => {
  let release!: () => void;
  const saved = { proactive: { enabled: false, runs_per_day: 4, max_minutes: 15 }, goals: [], rules: [], primary: false };
  await page.addInitScript(() => { localStorage.setItem('otto_base', location.origin); localStorage.setItem('otto_token', 'fixture'); });
  await page.route('**/api/v1/**', async r => {
    if (!new URL(r.request().url()).pathname.endsWith('/autonomy')) return r.fulfill({ json: [] });
    if (r.request().method() === 'PUT') {
      await new Promise<void>(resolve => { release = resolve; });
      return r.fulfill({ status: 503, json: { code: 'upstream', message: 'Synthetic autonomy save unavailable' } });
    }
    return r.fulfill({ json: saved });
  });
  await page.goto('/e2e/fixtures/personal-autonomy.html');
  await page.getByRole('button', { name: 'Add rule' }).click();
  const rule = page.getByLabel('Rule', { exact: true });
  await rule.fill('Ask before touching release');
  await page.keyboard.press('Tab'); // leaving the field saves it
  await expect.poll(() => !!release).toBe(true);
  await expect(page.getByText('Saving…')).toBeVisible();
  // A save in flight blocks leaving.
  await page.getByRole('button', { name: 'Leave autonomy' }).click();
  await expect(page).not.toHaveURL(/#\/fixture-away$/);
  release();
  await expect(page.getByText('Saving…')).toHaveCount(0);
  // The failed save keeps the draft; leaving now asks to discard it.
  await expect(rule).toHaveValue('Ask before touching release');
  await page.getByRole('button', { name: 'Leave autonomy' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Discard', exact: true }).click();
  await expect(page).toHaveURL(/#\/fixture-away$/);
});
