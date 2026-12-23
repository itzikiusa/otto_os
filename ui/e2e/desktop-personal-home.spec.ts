import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// The Personal Agents home: the agent list (main agent first, a status line
// each), one continuous conversation per agent (an intro and a ready composer
// before the first message), the panel beside it (Routines · Runs · Memory ·
// Setup), and — in Threads — personal-agent threads grouped under
// the agent's NAME with what started each one.
// Everything agent-side is route-mocked: no agent CLI runs.

test.use({ serviceWorkers: 'block' });

const MAIN = '01MAINAGENT0000000000000000';
const SCOUT = '01M1RX7QZDVJ236Y7MZKAD9XYZ';

// Times are relative to the run: a fixed calendar date turns a "next run"
// into the past, and a thread's last activity into History, a week later.
const at = (ms: number): string => new Date(Date.now() + ms).toISOString();
const HOUR = 3_600_000;
const NEXT_RUN = at(24 * HOUR);
const RAN_START = at(-2 * HOUR);
const RAN_END = at(-2 * HOUR + 180_000);
const LAST_ACTIVE = at(-HOUR);

/** Switch the app's color scheme the way Settings does (stored, reloaded). */
async function setScheme(page: Page, scheme: 'light' | 'dark'): Promise<void> {
  await page.evaluate((s) => localStorage.setItem('otto_scheme', s), scheme);
  await page.reload();
}

const row = (page: Page, id: string) => page.locator(`[data-testid="pa-agent-row"][data-agent-id="${id}"]`);
const pick = (page: Page, id: string) => row(page, id).locator('.side-row-main').click();
/** An entry of the page's ⋯ (the open agent's Routines, History, Settings). */
async function headerMenu(page: Page, name: string): Promise<void> {
  await page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true }).click();
  // "Agent panel" is a checkbox item.
  await expect(page.getByRole('menu').locator('[role^="menuitem"]').first()).toBeFocused();
  await page.getByRole('menu').getByRole('menuitem', { name, exact: true }).click();
}

async function openPanel(page: Page): Promise<void> {
  await page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitemcheckbox', { name: /^Agent panel/ }).click();
}

async function setup(page: Page): Promise<string> {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.removeItem('otto.pa.panel');
  }, ws);
  const agent = (id: string, name: string, extra: Record<string, unknown> = {}) => ({
    id, name, workspace_id: ws, avatar: '', soul_md: '', provider: 'claude', model: '', cwd: '', browser: false,
    delivery: { type: 'none' }, enabled: true, chat_session_id: null, created_by: null, created_by_agent: null,
    created_at: '2026-11-01T00:00:00Z', updated_at: '2026-11-01T00:00:00Z', ...extra,
  });
  const agents = [
    agent(SCOUT, 'Scout', { avatar: 'char:nerd', soul_md: 'Watches the build and digs into failures.', created_by_agent: MAIN }),
    agent(MAIN, 'Otto', { avatar: 'char:chief', soul_md: '<!-- otto-template:main-agent -->\nI’m your main agent: your one point of contact.' }),
  ];
  const schedule = { id: 'sch-1', agent_id: SCOUT, schedule: { cadence: 'cron', expr: '0 9 * * 0,1,2,3,4' }, timezone: 'Asia/Jerusalem', directive: 'Morning brief\nSummarise failing builds', enabled: true, permission: 'directed', last_run_at: null, next_run_at: NEXT_RUN, created_at: '', updated_at: '' };
  await page.route((url) => url.pathname === `/api/v1/workspaces/${ws}/personal-agents`, (r) => r.fulfill({ json: agents }));
  await page.route('**/api/v1/personal-agents/*/autonomy', (r) => {
    const main = r.request().url().includes(MAIN);
    return r.fulfill({ json: { primary: main, proactive: { enabled: false, runs_per_day: 4, max_minutes: 10 }, goals: [], rules: [], personality: { preset: main ? '' : 'nerdy', note: '' } } });
  });
  await page.route('**/api/v1/personal-agents/*/schedules', (r) => r.fulfill({ json: r.request().url().includes(SCOUT) ? [schedule] : [] }));
  await page.route('**/api/v1/personal-agents/*/routines', (r) => r.fulfill({ json: {
    agent: { id: SCOUT, name: 'Scout', enabled: true }, user_timezone: 'Asia/Jerusalem',
    routines: r.request().url().includes(SCOUT) ? [{ id: 'sch-1', agent_id: SCOUT, agent_name: 'Scout', name: 'Morning brief', instruction: schedule.directive, schedule: schedule.schedule, timezone: 'Asia/Jerusalem', enabled: true, paused: false, agent_paused: false, permission: 'directed', deliver: { type: 'chat' }, last_run_at: null, next_runs: [NEXT_RUN, '2026-11-09T07:00:00Z', '2026-11-10T07:00:00Z'] }] : [],
  } }));
  await page.route('**/api/v1/personal-agents/*/runs', (r) => r.fulfill({ json: r.request().url().includes(SCOUT) ? [{
    id: 'run-1', agent_id: SCOUT, schedule_id: 'sch-1', workspace_id: ws, status: 'ok', trigger: 'schedule', mode: 'scheduled', started_at: RAN_START, finished_at: RAN_END,
    summary: 'Two builds failed on main', report_path: '/x', report_rel: `${SCOUT}/reports/r.md`, delivered: false, delivery_error: null, error: null, session_id: 'thr-run', report_hash: null, attempts: 1, skipped_delivery: true, goal_id: null, read_only: false, created_at: RAN_START,
  }] : [] }));
  await page.route('**/api/v1/personal-agents/*/delegations', (r) => r.fulfill({ json: [{
    id: 'thr-del', workspace_id: ws, lead_agent_id: MAIN, lead_thread_id: 'thr-chat', member_agent_id: SCOUT, member_name: 'Scout', task: 'Why did the nightly build fail?', status: 'running', summary: '', created_at: LAST_ACTIVE, finished_at: null, delivered_at: null,
  }] }));
  await page.route('**/api/v1/personal-agents/*/instructions-proposal', (r) => r.fulfill({ json: { proposal: null, can_undo: false } }));
  await page.route('**/api/v1/personal-agents/*/memories', (r) => r.fulfill({ json: { version: 'v', items: [] } }));
  await page.route('**/api/v1/personal-agents/*/slack-as-me', (r) => r.fulfill({ json: { teams: [], available: [] } }));
  const dir = (id: string) => `/tmp/otto-e2e/personal/${id}`;
  const thread = (id: string, title: string, cwd: string, meta: Record<string, unknown>, status = 'idle', parent: string | null = null) => ({
    id, workspace_id: ws, provider: 'claude', title, cwd, status, access_mode: 'approval-required', created_by: 'root',
    created_at: RAN_START, last_active_at: LAST_ACTIVE, last_sequence: 1, parent_id: parent, meta,
  });
  const threads = [
    thread('thr-chat', 'Chat: Otto', dir(MAIN), { source: 'personal_agent', personal_agent: MAIN, personal_agent_chat: true }),
    thread('thr-run', 'Agent: Scout', dir(SCOUT), { source: 'personal_agent', personal_agent: SCOUT, personal_agent_name: 'Scout', run_id: 'run-1', trigger: 'schedule', routine: 'Morning brief', agent_mode: 'scheduled' }),
    thread('thr-del', 'Agent: Scout', dir(SCOUT), { source: 'personal_agent', personal_agent: SCOUT, personal_agent_name: 'Scout', delegated_by_agent: MAIN, delegated_by_name: 'Otto' }, 'working', 'thr-chat'),
  ];
  await page.route(`**/api/v1/workspaces/${ws}/runtime-sessions`, (r) => r.fulfill({ json: threads }));
  await page.route('**/api/v1/runtime-sessions', (r) => r.fulfill({ json: threads }));
  return ws;
}

test('the list switches agents, and one conversation stays put while the panel opens, closes and changes tab — light and dark', async ({ page }, info) => {
  await setup(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/personal-agents');
  const agents = page.getByTestId('pa-agents');
  await expect(agents.getByTestId('pa-agent-row').first()).toContainText('Otto');
  await expect(row(page, MAIN)).toContainText('Main agent. Ready');
  await expect(row(page, MAIN).locator('.side-row-main')).toHaveAttribute('aria-current', 'true');
  await expect(row(page, SCOUT)).toContainText('Working');
  await expect(page.getByTestId('pa-rail')).toHaveCount(0);
  await expect(page.locator('h1')).toHaveCount(1);
  await row(page, SCOUT).locator('.side-row-main').click({ button: 'right' });
  await expect(page.getByRole('menuitem', { name: 'Delete…', exact: true })).toBeVisible();
  await expectFullyInViewport(page, page.getByRole('menu'));
  await page.keyboard.press('Escape');
  await pick(page, MAIN);
  await expect(page).toHaveURL(new RegExp(`#/personal-agents/${MAIN}$`));
  // With work in the conversation the starter prompts wait behind one button.
  await page.getByTestId('pa-conversation').getByRole('button', { name: 'Suggestions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'What are my agents up to?' }).click();
  await expect(page.getByTestId('pa-composer')).toHaveValue('What are my agents up to?');
  await expect(page.getByTestId('pa-handoffs')).toContainText('Scout');
  await pick(page, SCOUT);
  await expect(page).toHaveURL(new RegExp(`#/personal-agents/${SCOUT}$`));
  await expect(page.getByTestId('pa-composer')).toHaveAttribute('aria-label', 'Message Scout');
  await expect(page.getByTestId('pa-latest-result')).toContainText('Two builds failed on main');
  await pick(page, MAIN);
  await expect(page.getByTestId('pa-composer')).toHaveAttribute('aria-label', 'Message Otto');
  await expect(page.getByTestId('pa-composer')).toHaveValue('What are my agents up to?');
  await pick(page, SCOUT);
  await expect(page.getByTestId('pa-composer')).toHaveAttribute('aria-label', 'Message Scout');
  await expect(page.getByTestId('pa-composer')).toHaveValue('');
  await page.getByTestId('pa-composer').fill('Keep this draft while I look around');
  await page.getByTestId('pa-composer').evaluate((el) => el.setAttribute('data-continuity-probe', 'original'));

  // The panel is the page's Detail pane beside the chat, open to start with.
  const panel = page.getByTestId('pa-routines-pane');
  const tab = (name: string) => panel.getByRole('tab', { name, exact: true });
  await expect(tab('Routines')).toHaveAttribute('aria-selected', 'true');
  await expect(panel.getByTestId('pa-routines')).toContainText('Morning brief');
  await expect(panel.getByTestId('pa-routines')).toContainText('Next ');
  // The handed-over work is a card in the conversation, not a second time here.
  await expect(page.getByTestId('pa-handoffs').locator('.state')).toHaveText(/^\s*Working, 1 h\s*$/);
  await expect(panel.getByTestId('pa-activity')).toHaveCount(0);
  // Its task is read in full in the list, and its card names the step it is at.
  const task = row(page, SCOUT).locator('.side-row-meta');
  await expect(task).toHaveText(/^\s*Working: Why did the nightly build fail\?\s*$/);
  expect(await task.evaluate((el) => el.scrollHeight <= el.clientHeight + 1 && el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await page.evaluate(async () => {
    const source = '/src/lib/live.ts';
    const { appLive } = await import(source);
    appLive.dispatch({ type: 'agent_runtime_event', event: {
      sequence: 2, ts: new Date().toISOString(), session_id: 'thr-del', type: 'turn_item.updated',
      turn_item: { id: 'i1', turn_id: 'u1', ordinal: 1, status: 'running', title: 'Reading the build log', type: 'dynamic_tool', tool_name: 'Read', input: {}, parent_item_id: null },
    } });
  });
  await expect(page.getByTestId('pa-handoffs').locator('.state')).toHaveText(/^\s*Reading the build log, 1 h\s*$/);
  await page.screenshot({ path: info.outputPath('pa-panel-routines.png') });
  // Forced colors drop fills and shadows: the selected tab keeps an edge of its own.
  await page.emulateMedia({ forcedColors: 'active' });
  const edge = (name: string) => tab(name).evaluate((el) => getComputedStyle(el, '::before').borderTopStyle);
  expect([await edge('Routines'), await edge('Memory')]).toEqual(['solid', 'none']);
  await page.screenshot({ path: info.outputPath('pa-panel-forced-colors.png') });
  await page.emulateMedia({ forcedColors: 'none' });
  // Too narrow, the tabs scroll behind a "More tabs" button; it goes again as
  // soon as they fit without it, not only when they fit beside it.
  const strip = panel.locator('.otabs').first();
  const natural = await strip.locator('.otabs-row').evaluate((el) => (el as HTMLElement).offsetWidth);
  await strip.evaluate((el) => { el.style.inlineSize = '150px'; });
  await expect(panel.getByTestId('tabs-more')).toBeVisible();
  await strip.evaluate((el, w) => { el.style.inlineSize = `${w + 6}px`; }, natural);
  await expect(panel.getByTestId('tabs-more')).toHaveCount(0);
  await strip.evaluate((el) => { el.style.removeProperty('inline-size'); });
  await expectFullyInViewport(page, panel);
  await page.getByTestId('pa-routines-pane-close').click();
  await expect(panel).toBeHidden();
  await openPanel(page);
  await expect(panel).toBeVisible();
  await page.getByTestId('pa-routines-pane-close').click();
  await expect(panel).toBeHidden();
  await expect(page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true })).toBeFocused();
  await expect(page.getByTestId('pa-composer')).toHaveAttribute('data-continuity-probe', 'original');
  await expect(page.getByTestId('pa-composer')).toHaveValue('Keep this draft while I look around');

  await headerMenu(page, 'History');
  await expect(tab('Runs')).toHaveAttribute('aria-selected', 'true');
  await expect(panel).toContainText('Two builds failed on main');
  await headerMenu(page, 'Settings');
  await expect(tab('Setup')).toHaveAttribute('aria-selected', 'true');
  await expect(panel.getByTestId('pa-personality').getByLabel('Tone')).toHaveValue('nerdy');
  await tab('Memory').click();
  await expect(page).toHaveURL(new RegExp(`#/personal-agents/${SCOUT}/memory$`));
  await expect(page.getByTestId('pa-conversation')).toHaveCount(1);
  // The focus is in the panel, so Escape closes it.
  await page.keyboard.press('Escape');
  await expect(panel).toBeHidden();
  await expect(page).toHaveURL(new RegExp(`#/personal-agents/${SCOUT}$`));
  await expect(page.getByTestId('pa-composer')).toHaveAttribute('data-continuity-probe', 'original');
  await expect(page.getByTestId('pa-composer')).toHaveValue('Keep this draft while I look around');

  for (const scheme of ['light', 'dark'] as const) {
    await setScheme(page, scheme);
    await expect(page.getByTestId('pa-composer')).toBeVisible();
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ path: info.outputPath(`pa-focus-${scheme}.png`) });
    await headerMenu(page, 'Settings');
    await expect(panel.getByTestId('pa-personality')).toBeVisible();
    await page.screenshot({ path: info.outputPath(`pa-focus-settings-${scheme}.png`) });
    await page.getByTestId('pa-routines-pane-close').click();
    await expect(panel).toBeHidden();
  }

  await page.getByTestId('page-header').getByRole('button', { name: 'New agent', exact: true }).click();
  const create = page.getByRole('dialog', { name: 'New agent', exact: true });
  await expect(create.getByLabel('Name', { exact: true })).toBeVisible();
  await expect(create.getByLabel('What it does')).toBeVisible();
  await expect(create.getByLabel('Personality')).toBeHidden();
  await create.locator('summary').click();
  await expect(create.getByLabel('Personality')).toBeVisible();
  await page.keyboard.press('Escape');

  for (const width of [1024, 390, 320]) {
    await page.setViewportSize({ width, height: 844 });
    // A phone shows the chat; its list is one Back away.
    await expectFullyInViewport(page, width > 640 ? agents : page.getByTestId('phone-back'));
    await expectNoHorizontalOverflow(page);
    // History and Routines are both in reach at every width.
    await headerMenu(page, 'History');
    await expect(tab('Runs')).toHaveAttribute('aria-selected', 'true');
    await expectFullyInViewport(page, panel);
    await page.getByTestId('pa-routines-pane-close').click();
    await expect(panel).toBeHidden();
    await headerMenu(page, 'Routines');
    await expect(panel.getByTestId('pa-routines')).toContainText('Morning brief');
    await expectFullyInViewport(page, panel);
    await page.getByTestId('pa-routines-pane-close').click();
    await expect(panel).toBeHidden();
    await page.screenshot({ path: info.outputPath(`pa-focus-${width}.png`) });
  }
});

test('phone Focus keeps settings, memory, history and nested routine forms usable', async ({ page }, info) => {
  await setup(page);
  for (const [width, height] of [[390, 844], [844, 390]]) {
    await page.setViewportSize({ width, height });
    await page.goto(`/#/personal-agents/${SCOUT}`);
    await page.getByTestId('pa-composer').fill('Keep my phone draft');
    await headerMenu(page, 'Settings');
    const panel = page.getByTestId('pa-routines-pane');
    await expect(panel.getByRole('tablist', { name: 'Agent sections', exact: true })).toBeVisible();
    for (const name of ['Memory', 'Runs', 'Setup']) {
      await panel.getByRole('tab', { name, exact: true }).click();
      await expect(panel.getByRole('tab', { name, exact: true })).toHaveAttribute('aria-selected', 'true');
      await expectFullyInViewport(page, panel);
      await expectNoHorizontalOverflow(page);
    }
    await page.screenshot({ path: info.outputPath(`pa-phone-settings-${width}.png`) });
    await page.keyboard.press('Escape');
    await expect(panel).toBeHidden();
    await headerMenu(page, 'Routines');
    await expect(panel.getByRole('tab', { name: 'Routines', exact: true })).toHaveAttribute('aria-selected', 'true');
    await panel.getByRole('button', { name: 'Add routine', exact: true }).click();
    const form = page.getByRole('dialog', { name: 'New routine for Scout', exact: true });
    await expectFullyInViewport(page, form);
    await form.getByLabel('What should it do?').fill('Send me a daily summary');
    await expect(form.getByLabel('Timezone', { exact: true })).toBeAttached();
    await form.getByRole('button', { name: 'Add routine', exact: true }).scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, form.getByRole('button', { name: 'Add routine', exact: true }));
    await page.screenshot({ path: info.outputPath(`pa-phone-routine-${width}.png`) });
    await form.getByRole('button', { name: 'Cancel', exact: true }).click();
    // The panel is the Detail pane: a sheet on a phone, inline when it fits.
    await expect(panel).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(panel).toBeHidden();
    await expect(page.getByTestId('pa-composer')).toHaveValue('Keep my phone draft');
  }
});

test('a paused agent says its routines won’t run, with Resume right there', async ({ page }) => {
  await setup(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/#/personal-agents/${SCOUT}`);
  await expect(page.getByTestId('pa-conversation')).toBeVisible();
  await page.evaluate(async (id) => {
    const path = '/src/lib/stores/personalAgents.svelte.ts';
    const { personalAgents } = await import(/* @vite-ignore */ path);
    personalAgents.agents = personalAgents.agents.map((a: { id: string }) => (a.id === id ? { ...a, enabled: false } : a));
  }, SCOUT);
  await expect(page.getByTestId('pa-paused-banner')).toContainText('its routines won’t run');
  await expect(page.getByTestId('pa-paused-banner').getByRole('button', { name: 'Resume' })).toBeVisible();
  await expect(row(page, SCOUT)).toContainText('Paused');
  await expect(page.getByTestId('pa-side-panel').getByTestId('pa-routines')).toContainText('Won’t run — the agent is paused');
});

test('no chat yet: a running routine replaces the intro, and its first result opens the chat live', async ({ page }) => {
  await setup(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/#/personal-agents/${SCOUT}`);
  await expect(page.getByTestId('pa-intro')).toBeVisible();
  // The first read of its runs is in: its answer sets the flag this test sets.
  await expect(page.getByTestId('pa-latest-result')).toBeVisible();
  const store = async (fn: string) =>
    page.evaluate(async ([id, body]) => {
      const path = '/src/lib/stores/personalAgents.svelte.ts';
      const { personalAgents } = await import(/* @vite-ignore */ path);
      new Function('pa', 'id', body)(personalAgents, id);
    }, [SCOUT, fn] as const);
  // The run is on: a calm "Running …" in the body, no starter chips.
  await store('pa.runningByAgent = { ...pa.runningByAgent, [id]: true };');
  await expect(page.getByTestId('pa-run-wait')).toContainText('Running');
  await expect(page.getByRole('group', { name: 'Try asking' })).toHaveCount(0);
  // The run pinned the agent's chat (daemon: personal_agent_changed → refetch): no reload needed.
  await store('pa.runningByAgent = { ...pa.runningByAgent, [id]: false }; pa.agents = pa.agents.map((a) => (a.id === id ? { ...a, chat_session_id: "thr-run" } : a));');
  await expect(page.getByTestId('pa-intro')).toHaveCount(0);
});

test('Threads keeps an agent’s chat under its NAME, folds its runs into “Agent runs”, and badges what started each', async ({ page }, info) => {
  await setup(page);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/threads');
  const sidebar = page.getByTestId('threads-sidebar');
  // The chat's row names the agent as its project — never its folder's ULID.
  await expect(sidebar.getByTestId('thread-row-thr-chat').locator('.tr-proj')).toHaveText('Otto');
  await expect(sidebar).not.toContainText(SCOUT);
  await expect(page.getByTestId('thread-badge-thr-chat')).toHaveText('Chat');
  // Routine runs and delegated work are not conversations a person started:
  // they sit in one folded "Agent runs" group, opened on demand.
  const runs = sidebar.getByTestId('threads-group-agent-runs');
  await expect(runs).toContainText('Agent runs');
  await runs.getByRole('button', { expanded: false }).click();
  await expect(sidebar).not.toContainText(SCOUT);
  await expect(page.getByTestId('thread-badge-thr-run')).toHaveText('Scheduled · Morning brief');
  await expect(page.getByTestId('thread-badge-thr-del')).toHaveText('Delegated by Otto');
  // The breadcrumb names the agent too.
  await expect(page.locator('body')).not.toContainText('01MAINAGENT');
  for (const scheme of ['light', 'dark'] as const) {
    await setScheme(page, scheme);
    await expect(page.getByTestId('thread-badge-thr-chat')).toHaveText('Chat');
    await page.screenshot({ path: info.outputPath(`threads-agent-groups-${scheme}.png`) });
  }
});

test('phone: the list pushes to one conversation, and Back returns to it', async ({ page }, info) => {
  await setup(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto(`/#/personal-agents/${SCOUT}`);
  await expect(page.getByTestId('pa-rail')).toHaveCount(0);
  await expect(page.getByTestId('pa-conversation')).toBeVisible();
  await expect(page.getByTestId('pa-agents')).toBeHidden();
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('pa-home-phone.png') });
  await page.getByTestId('phone-back').click();
  await expect(row(page, MAIN)).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await pick(page, MAIN);
  await expect(page.getByTestId('pa-composer')).toHaveAttribute('aria-label', 'Message Otto');
});

test('the panel’s keyboard tabs retain selected focus when unsaved navigation is declined', async ({ page }) => {
  await setup(page);
  await page.route('**/api/v1/personal-agents/*/context', (route) => route.fulfill({ json: {
    content: 'Saved context', version: 'v1', path: '/tmp/context.md', exists: true,
  } }));
  await page.goto(`/#/personal-agents/${SCOUT}/memory`);
  const sheet = page.getByTestId('pa-routines-pane');
  await sheet.getByTestId('agent-document').getByRole('button', { name: 'Edit context', exact: true }).click();
  await sheet.getByRole('textbox', { name: 'Context Markdown' }).fill('Unsaved context');
  const memory = sheet.getByRole('tab', { name: 'Memory', exact: true });
  await memory.focus();
  await memory.press('ArrowLeft');
  await page.getByRole('button', { name: 'Keep editing', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/${SCOUT}/memory$`));
  await expect(memory).toBeFocused();
  await expect(memory).toHaveAttribute('aria-selected', 'true');
  await expect(sheet.getByRole('textbox', { name: 'Context Markdown' })).toHaveValue('Unsaved context');
  await memory.press('ArrowLeft');
  await page.getByRole('button', { name: 'Discard', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`/${SCOUT}/activity$`));
  await expect(page.getByRole('tab', { name: 'Runs', exact: true })).toBeFocused();
});
