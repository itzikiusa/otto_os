import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { openPage, expectNoHorizontalOverflow, expectContentHasHeight } from './helpers';

// Scheduled Tasks E2E. Drives the API against the isolated E2E daemon (the
// OTTO_E2E agent stub returns a deterministic markdown report for the
// `OTTO_TASK: scheduled_task` sentinel, so a manual run completes offline), then
// renders the page in the desktop browser. Desktop-browser project only.
//
// The full route → policy → auth → engine → repo → report-file stack is
// exercised by the manual run + report fetch (no live agent, no network).

const V1 = '/api/v1';

let base = '';
let wsA = '';
let wsB = '';
let taskId = '';

test.beforeAll(async () => {
  const a = await apiCtx();
  base = a.base;
  wsA = await seedWorkspace(a.ctx, base);
  wsB = await seedWorkspace(a.ctx, base);

  // Create an interval (hourly) agent_prompt task in workspace A.
  const r = await a.ctx.post(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`, {
    data: {
      name: 'E2E Nightly Review',
      prompt: 'Review the tickets and produce a report.',
      schedule: { cadence: 'interval', every_min: 60 },
      destination: { type: 'none' },
      enabled: true,
    },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  const task = await r.json();
  taskId = task.id;
  expect(task.name).toBe('E2E Nightly Review');
  expect(task.enabled).toBe(true);
  // next_run_at is computed on create for display.
  expect(task.next_run_at, 'next_run_at set on create').toBeTruthy();
  await a.ctx.dispose();
});

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, wsA);
});

test.describe('scheduled tasks API (route → policy → engine → report)', () => {
  test('validation: sub-5-min interval, bad cron, bad sandbox/retries/tz rejected', async () => {
    const { ctx } = await apiCtx();
    const bad = async (data: any) =>
      (await ctx.post(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`, { data })).status();
    expect(await bad({ name: 'too fast', schedule: { cadence: 'interval', every_min: 1 } })).toBe(400);
    expect(await bad({ name: 'bad cron', schedule: { cadence: 'cron', expr: '99 9 * * 1' } })).toBe(400);
    expect(await bad({ name: 'bad sandbox', sandbox: 'vm' })).toBe(400);
    expect(await bad({ name: 'too many retries', max_retries: 9 })).toBe(400);
    expect(await bad({ name: 'bad tz', timezone: 'Mars/Phobos' })).toBe(400);
    expect(await bad({ name: 'bad provider', provider: 'has spaces!' })).toBe(400);
    expect(await bad({ name: 'workflow no id', kind: 'workflow' })).toBe(400);
    await ctx.dispose();
  });

  test('v2: codex provider + cron + worktree + retries persist', async () => {
    const { ctx } = await apiCtx();
    const r = await ctx.post(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`, {
      data: {
        name: 'E2E v2 task',
        prompt: 'do it',
        provider: 'codex',
        schedule: { cadence: 'cron', expr: '0 9 * * 1' },
        timezone: 'Europe/London',
        sandbox: 'worktree',
        max_retries: 2,
        notify_on_change: true,
      },
    });
    expect(r.ok(), await r.text()).toBeTruthy();
    const t = await r.json();
    expect(t.provider).toBe('codex');
    expect(t.schedule.cadence).toBe('cron');
    expect(t.schedule.expr).toBe('0 9 * * 1');
    expect(t.timezone).toBe('Europe/London');
    expect(t.sandbox).toBe('worktree');
    expect(t.max_retries).toBe(2);
    expect(t.notify_on_change).toBe(true);
    // A cron cadence still computes a next_run_at for display.
    expect(t.next_run_at, 'cron next_run_at set').toBeTruthy();
    await ctx.dispose();
  });

  test('v2: shell provider runs a REAL command end-to-end (no agent stub)', async () => {
    // The shell path has no OTTO_E2E stub — it actually runs `/bin/sh -c <prompt>`,
    // so this proves a non-claude provider executes route→engine→report→fetch.
    const { ctx } = await apiCtx();
    const t = await (
      await ctx.post(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`, {
        data: {
          name: 'E2E shell echo',
          provider: 'shell',
          prompt: 'echo otto-shell-e2e-marker',
          schedule: { cadence: 'interval', every_min: 60 },
        },
      })
    ).json();
    expect(t.provider).toBe('shell');

    const run = await (await ctx.post(`${base}${V1}/scheduled-tasks/${t.id}/run`, { data: {} })).json();
    let final = run;
    for (let i = 0; i < 40 && final.status === 'running'; i++) {
      await new Promise((res) => setTimeout(res, 250));
      const runs = await (await ctx.get(`${base}${V1}/scheduled-tasks/${t.id}/runs`)).json();
      final = runs.find((x: any) => x.id === run.id) ?? final;
    }
    expect(final.status, JSON.stringify(final)).toBe('ok');
    expect(final.report_rel).toBeTruthy();
    // The stored report embeds the real /bin/sh stdout.
    const md = await (await ctx.get(`${base}${V1}/scheduled-tasks/runs/${run.id}/report`)).text();
    expect(md).toContain('otto-shell-e2e-marker');
    await ctx.dispose();
  });

  test('a failing shell run keeps its output, says why, and shows on the task badge', async () => {
    const { ctx } = await apiCtx();
    const t = await (
      await ctx.post(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`, {
        data: {
          name: 'E2E shell fail',
          provider: 'shell',
          prompt: 'echo otto-fail-marker >&2; exit 3',
          schedule: { cadence: 'interval', every_min: 60 },
        },
      })
    ).json();
    // Armed at creation: the row carries armed_at, and next_run_at is a period out.
    expect(t.armed_at, 'armed_at set on create').toBeTruthy();
    const run = await (await ctx.post(`${base}${V1}/scheduled-tasks/${t.id}/run`, { data: {} })).json();
    let final = run;
    for (let i = 0; i < 40 && final.status === 'running'; i++) {
      await new Promise((res) => setTimeout(res, 250));
      const runs = await (await ctx.get(`${base}${V1}/scheduled-tasks/${t.id}/runs`)).json();
      final = runs.find((x: any) => x.id === run.id) ?? final;
    }
    expect(final.status, JSON.stringify(final)).toBe('error');
    expect(final.error).toContain('exited with 3');
    expect(final.report_rel, 'the failed command output is kept as the report').toBeTruthy();
    const md = await (await ctx.get(`${base}${V1}/scheduled-tasks/runs/${run.id}/report`)).text();
    expect(md).toContain('otto-fail-marker');
    // A manual run's outcome is the task's status too.
    const after = await (await ctx.get(`${base}${V1}/scheduled-tasks/${t.id}`)).json();
    expect(after.last_status).toBe('error');
    // A finished run can't be stopped.
    const stop = await ctx.post(`${base}${V1}/scheduled-tasks/runs/${run.id}/cancel`, { data: {} });
    expect(stop.status()).toBe(409);
    await ctx.dispose();
  });

  test('cron fires closer than 5 minutes apart are rejected', async () => {
    const { ctx } = await apiCtx();
    const status = async (expr: string) =>
      (
        await ctx.post(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`, {
          data: { name: `cron ${expr}`, schedule: { cadence: 'cron', expr }, enabled: false },
        })
      ).status();
    expect(await status('* * * * *')).toBe(400);
    expect(await status('0,1 9 * * *')).toBe(400);
    expect(await status('*/15 * * * *')).toBe(200);
    await ctx.dispose();
  });

  test('list is workspace-scoped (A task absent from B)', async () => {
    const { ctx } = await apiCtx();
    const a = await (await ctx.get(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`)).json();
    expect(a.some((t: any) => t.id === taskId)).toBe(true);
    const b = await (await ctx.get(`${base}${V1}/workspaces/${wsB}/scheduled-tasks`)).json();
    expect(b.some((t: any) => t.id === taskId), 'A task must not appear in B').toBe(false);
    await ctx.dispose();
  });

  test('run now → ok run with a summary, and a fetchable markdown report', async () => {
    const { ctx } = await apiCtx();
    // Run now returns the run at once (still `running`) and executes it in the
    // background — poll until it settles.
    const run = await (await ctx.post(`${base}${V1}/scheduled-tasks/${taskId}/run`, { data: {} })).json();
    expect(run.trigger).toBe('manual');

    let final = run;
    for (let i = 0; i < 20 && final.status === 'running'; i++) {
      await new Promise((res) => setTimeout(res, 250));
      const runs = await (await ctx.get(`${base}${V1}/scheduled-tasks/${taskId}/runs`)).json();
      final = runs.find((x: any) => x.id === run.id) ?? final;
    }
    expect(final.status, JSON.stringify(final)).toBe('ok');
    expect(final.summary).toContain('Reviewed');
    expect(final.report_rel).toBeTruthy();

    // The stored report is fetchable as markdown and carries the report shape.
    const rep = await ctx.get(`${base}${V1}/scheduled-tasks/runs/${run.id}/report`);
    expect(rep.ok(), await rep.text()).toBeTruthy();
    const md = await rep.text();
    expect(md).toContain('Processed-ticket follow-up review');
    expect(md).toContain('\n---\n');
    await ctx.dispose();
  });

  test('v2: undelivered reports never establish a notification baseline', async () => {
    const { ctx } = await apiCtx();
    const t = await (
      await ctx.post(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`, {
        data: {
          name: 'E2E notify',
          prompt: 'review',
          schedule: { cadence: 'interval', every_min: 60 },
          notify_on_change: true,
        },
      })
    ).json();

    const runOnce = async () => {
      const run = await (await ctx.post(`${base}${V1}/scheduled-tasks/${t.id}/run`, { data: {} })).json();
      let final = run;
      for (let i = 0; i < 20 && final.status === 'running'; i++) {
        await new Promise((res) => setTimeout(res, 250));
        const runs = await (await ctx.get(`${base}${V1}/scheduled-tasks/${t.id}/runs`)).json();
        final = runs.find((x: any) => x.id === run.id) ?? final;
      }
      return final;
    };

    const first = await runOnce();
    expect(first.status, JSON.stringify(first)).toBe('ok');
    expect(first.delivered).toBe(false);
    expect(first.skipped_delivery).toBe(false);

    // Store-only runs have no successful delivery to suppress. The state
    // regressions separately cover a delivered, same-destination baseline.
    const second = await runOnce();
    expect(second.status).toBe('ok');
    expect(second.report_hash).toBe(first.report_hash);
    expect(second.delivered).toBe(false);
    expect(second.skipped_delivery, 'store-only is not a prior delivery').toBe(false);

    // This isolated workspace has no Slack integration: exercise failed
    // delivery without sending anything externally, and ensure it retries.
    const patched = await ctx.patch(`${base}${V1}/scheduled-tasks/${t.id}`, {
      data: { destination: { type: 'slack', chat_id: 'fixture-no-integration' } },
    });
    expect(patched.ok(), await patched.text()).toBeTruthy();
    for (let attempt = 0; attempt < 2; attempt += 1) {
      const failedDelivery = await runOnce();
      expect(failedDelivery.status).toBe('ok');
      expect(failedDelivery.delivered).toBe(false);
      expect(failedDelivery.delivery_error).toContain('no slack integration');
      expect(failedDelivery.skipped_delivery, 'failed delivery must be retried').toBe(false);
    }
    await ctx.dispose();
  });

  test('report route 404s for an unknown run id', async () => {
    const { ctx } = await apiCtx();
    const r = await ctx.get(`${base}${V1}/scheduled-tasks/runs/does-not-exist/report`);
    expect(r.status()).toBe(404);
    await ctx.dispose();
  });

  test('presets include the ticket follow-up + recurring review/security scans', async () => {
    const { ctx } = await apiCtx();
    const presets = await (await ctx.get(`${base}${V1}/scheduled-tasks/presets`)).json();
    const ids = presets.map((p: any) => p.id);
    expect(ids).toContain('ticket-followup-review');
    expect(ids).toContain('weekly-security-scan');
    expect(ids).toContain('weekly-code-review');
    await ctx.dispose();
  });

  test('patch enabled, then delete', async () => {
    const { ctx } = await apiCtx();
    // Create a throwaway task to delete.
    const t = await (
      await ctx.post(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`, {
        data: { name: 'E2E Disposable', schedule: { cadence: 'daily', at: '03:00' } },
      })
    ).json();
    let r = await ctx.patch(`${base}${V1}/scheduled-tasks/${t.id}`, { data: { enabled: false } });
    expect(r.ok()).toBeTruthy();
    expect((await r.json()).enabled).toBe(false);
    r = await ctx.delete(`${base}${V1}/scheduled-tasks/${t.id}`);
    expect(r.ok()).toBeTruthy();
    r = await ctx.get(`${base}${V1}/scheduled-tasks/${t.id}`);
    expect(r.status()).toBe(404);
    await ctx.dispose();
  });
});

test.describe('scheduled tasks UI', () => {
  // The rows with Run now and their runs are the List view (the week: desktop-schedule-week).
  test.beforeEach(async ({ page }) => {
    await page.addInitScript(() => localStorage.setItem('otto.schedule.view', 'list'));
  });

  test('Fires next expands the upcoming schedules', async ({ page }) => {
    const { ctx } = await apiCtx();
    const workspace = await seedWorkspace(ctx, base);
    try {
      for (const [name, at] of [['Morning brief', '08:30'], ['Evening review', '18:00']]) {
        const response = await ctx.post(`${base}${V1}/workspaces/${workspace}/scheduled-tasks`, {
          data: { name, prompt: 'Summarize changes.', schedule: { cadence: 'daily', at }, timezone: 'UTC', enabled: true },
        });
        expect(response.ok(), await response.text()).toBeTruthy();
      }
    } finally {
      await ctx.dispose();
    }
    await page.addInitScript((id) => localStorage.setItem('otto_workspace', id), workspace);
    await openPage(page, 'scheduled-tasks');
    const radar = page.getByRole('region', { name: 'Fires next' });
    const toggle = radar.getByRole('button', { name: 'Next 2 upcoming', exact: true });
    await expect(toggle).toHaveAttribute('aria-expanded', 'false');
    await toggle.click();
    const upcoming = radar.getByRole('list');
    await expect(upcoming.getByRole('listitem')).toHaveCount(2);
    await expect(upcoming).toContainText('Morning brief');
    await expect(upcoming).toContainText('Evening review');
    await radar.getByRole('button', { name: 'Hide upcoming', exact: true }).click();
    await expect(upcoming).toHaveCount(0);
  });

  test('report formatter load failure offers recovery and keeps plain text usable', async ({ page }) => {
    let blocked = 0;
    await page.route('**/src/lib/md.ts*', async route => {
      blocked++;
      await route.abort();
    });
    await openPage(page, 'scheduled-tasks');
    const task = page.locator(`[data-task-id="${taskId}"]`);
    await task.getByRole('button', { name: 'Run now', exact: true }).click();
    await task.getByRole('button', { name: 'View report', exact: true }).first().click();
    await expect(page.getByText('Couldn’t load formatted report', { exact: true })).toBeVisible();
    expect(blocked).toBeGreaterThan(0);
    await expect(page.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
    await page.getByRole('button', { name: 'Plain text', exact: true }).click();
    await expect(page.locator('pre.report')).toContainText('Processed-ticket follow-up review');
  });

  test('page renders the seeded task; Run now produces a report row', async ({ page }) => {
    await openPage(page, 'scheduled-tasks');
    await expect(page.getByText('E2E Nightly Review').first()).toBeVisible({ timeout: 15_000 });
    await expectContentHasHeight(page);
    await expectNoHorizontalOverflow(page);

    // Self-contained (tests run in parallel): trigger a run from the UI. The
    // handler runs the task (OTTO_E2E stub → instant report) AND auto-expands the
    // run history, so the report summary appears without a separate "Runs" click.
    const task = page.locator(`[data-task-id="${taskId}"]`);
    await task.scrollIntoViewIfNeeded();
    await task.getByRole('button', { name: 'Run now', exact: true }).click();
    await expect(task.getByText('Reviewed').first()).toBeVisible({ timeout: 15_000 });
  });

  test('create form exposes v2 controls (provider, cron, timezone, sandbox, toggles)', async ({ page }) => {
    await openPage(page, 'scheduled-tasks');
    await page.getByRole('button', { name: 'New task' }).click();
    // Provider select + the new toggles are present.
    await expect(page.getByText('Provider', { exact: true })).toBeVisible();
    // The rarer fields (sandbox, retries, delivery rules) sit behind "Advanced".
    await page.getByRole('button', { name: /Advanced/ }).click();
    await expect(page.getByText('Only deliver when the report meaningfully changes')).toBeVisible();
    // Switching the cadence to Cron reveals the cron expression + timezone fields.
    await page.locator('select').filter({ hasText: 'Interval' }).selectOption('cron');
    await expect(page.getByText('Cron expression (5 fields)')).toBeVisible();
    await expect(page.getByText('Timezone', { exact: true })).toBeVisible();
    // Sandbox control is present for an agent task.
    await expect(page.getByText('Sandbox', { exact: true })).toBeVisible();
  });

  test('a too-short interval: the first Create click saves, says why and focuses the field (A10)', async ({ page }) => {
    await openPage(page, 'scheduled-tasks');
    await page.getByRole('button', { name: 'New task' }).click();
    await page.getByPlaceholder('Nightly ticket review').fill('E2E short interval');
    await page.locator('#sched-prompt').fill('Review recent tickets.');
    await page.locator('#sched-every').fill('2');
    // One click straight from the field: the hint used to appear on blur and
    // push the button down between mousedown and mouseup, losing the click.
    await page.getByRole('button', { name: 'Create task' }).click();
    await expect(page.locator('#sched-every-err')).toHaveText('The shortest interval is 5 minutes');
    await expect(page.locator('#sched-every')).toBeFocused();
  });

  test('create form: "Custom…" provider reveals a slug input and persists it', async ({ page }) => {
    await openPage(page, 'scheduled-tasks');
    await page.getByRole('button', { name: 'New task' }).click();
    await page.getByPlaceholder('Nightly ticket review').fill('E2E custom provider');
    await page.locator('#sched-prompt').fill('Summarize recent changes.');

    // The provider <select> is the one carrying a 'codex' option.
    const providerSel = page
      .locator('select')
      .filter({ has: page.locator('option', { hasText: 'codex' }) });
    await providerSel.selectOption('custom');

    const slug = page.getByPlaceholder(/register it in Settings first/);
    await expect(slug).toBeVisible();
    await slug.fill('my-custom-agent');
    await page.getByRole('button', { name: 'Create task' }).click();

    // The task appears in the list, and the persisted provider is the custom slug.
    await expect(page.getByText('E2E custom provider').first()).toBeVisible({ timeout: 15_000 });
    const { ctx } = await apiCtx();
    const tasks = await (await ctx.get(`${base}${V1}/workspaces/${wsA}/scheduled-tasks`)).json();
    const created = tasks.find((x: { name: string }) => x.name === 'E2E custom provider');
    expect(created?.provider).toBe('my-custom-agent');
    await ctx.dispose();
  });
});
