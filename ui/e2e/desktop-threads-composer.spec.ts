import { test, expect, type APIRequestContext, type Locator, type Page } from '@playwright/test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// The Threads composer and timeline on REAL fake-agent threads: Codex runs
// otto-fake-codex (`codex app-server`), Claude otto-fake-claude (stream-json);
// both answer `slow <s>` with "Working…" and take a steer meanwhile
// ("steered: <text>"). Needs OTTO_E2E_BIN on a build with the fakes beside it.
//   • ONE primary button that says what it will do: Send idle, Stop while the
//     agent works with nothing typed, Steer (default) / Queue with a draft;
//     ⌘↵ the other one; the choice in the toolbar ⋯ › View (composerSend.ts).
//   • The / popup lists the agent's own commands (hostCommands.ts).
//   • ↑ / ↓ recall sent prompts (promptHistory.ts).
//   • Files dropped on the pane attach like a paste (composerDrop.ts).
//   • A terminal selection → "Add to chat" context chip (TerminalAddToChat).
//   • ⋯ › View › Tool calls: show all / hide successful / hide all (workLog.ts).
// ─────────────────────────────────────────────────────────────────────────────

test.use({ serviceWorkers: 'block' });

let ctx: APIRequestContext;
let base = '';
let wsId = '';
let fixtureDir = '';

test.beforeAll(async () => {
  const c = await apiCtx();
  ctx = c.ctx;
  base = c.base;
  fixtureDir = mkdtempSync(join(tmpdir(), 'otto-e2e-threads-composer-'));
  writeFileSync(join(fixtureDir, 'README.md'), '# Threads composer\n');
  const r = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Composer WS', root_path: fixtureDir } });
  expect(r.ok(), await r.text()).toBeTruthy();
  wsId = (await r.json()).id as string;
});

test.afterAll(async () => {
  if (ctx && wsId) {
    const rows = (await (await ctx.get(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`)).json()) as { id: string }[];
    for (const s of rows) await ctx.post(`${base}/api/v1/runtime-sessions/${s.id}/close`).catch(() => {});
  }
  await ctx?.dispose();
  if (fixtureDir) rmSync(fixtureDir, { recursive: true, force: true });
});

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    localStorage.removeItem('otto_threads_prefs_v1');
  }, wsId);
  await page.setViewportSize({ width: 1440, height: 900 });
});

async function open(page: Page, provider: 'codex' | 'claude' | 'gemini', title: string): Promise<{ id: string; thread: Locator }> {
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider, cwd: fixtureDir, title } });
  expect(r.ok(), await r.text()).toBeTruthy();
  const id = (await r.json()).id as string;
  await page.goto(`/#/threads/${id}`);
  const thread = page.getByTestId(`runtime-thread-${id}`);
  await expect(thread).toBeVisible({ timeout: 30_000 });
  return { id, thread };
}

async function send(thread: Locator, text: string, reply = `echo: ${text}`): Promise<void> {
  await thread.getByTestId('runtime-composer').fill(text);
  await thread.getByTestId('runtime-send').click();
  await expect(thread.getByText(reply, { exact: false }).last()).toBeVisible({ timeout: 20_000 });
}

/** Start a turn that runs ~`secs` and wait until the agent is working. */
async function startSlow(thread: Locator, secs: number): Promise<void> {
  await thread.getByTestId('runtime-composer').fill(`slow ${secs}`);
  await thread.getByTestId('runtime-send').click();
  await expect(thread.getByText('Working…').last()).toBeVisible({ timeout: 20_000 });
}

async function pickView(page: Page, name: string): Promise<void> {
  await page.getByTestId('threads-thread-menu').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'View', exact: true }).click();
  await page.locator('.ctx-submenu').getByRole('menuitemcheckbox', { name }).click();
}

for (const provider of ['codex', 'claude'] as const) {
  test(`${provider}: one primary button — Stop, then Queue or Steer with a draft; ⌘↵ the other; the View choice`, async ({ page }) => {
    test.setTimeout(150_000);
    const { thread } = await open(page, provider, `Primary ${provider}`);
    const composer = thread.getByTestId('runtime-composer');
    const primary = thread.getByTestId('runtime-send');
    const stop = thread.getByTestId('runtime-stop');
    await expect(primary).toHaveAttribute('data-delivery', 'send');
    await expect(stop).toHaveCount(0);

    // Working with nothing typed: Stop is the one button.
    await startSlow(thread, 12);
    await expect(stop).toBeVisible();
    await expect(primary).toHaveCount(0);
    // New devices steer into the live turn where supported.
    await composer.fill('default steer');
    await expect(primary).toHaveAttribute('data-delivery', 'steer');
    await composer.press('Enter');
    await expect(thread.getByText('steered: default steer').last()).toBeVisible();
    // Explicitly switch to Queue. Stop steps back and ⌘↵ still steers.
    await pickView(page, 'While working, messages queue');
    await composer.fill('queued one');
    await expect(primary).toHaveAttribute('data-delivery', 'queue');
    await expect(primary).toHaveAttribute('aria-label', 'Queue — sends when this turn ends');
    await expect(primary).toHaveAttribute('title', /⌘↵ steers/);
    await expect(stop).toBeVisible();
    const [p, s] = [await primary.boundingBox(), await stop.boundingBox()];
    expect(s!.width).toBeLessThan(p!.width);
    await composer.press('Enter');
    await expect(thread.getByTestId('runtime-queued')).toHaveCount(1);
    // ⌘↵ steers into the running turn (the queue bar's path).
    await composer.fill('also check b');
    await composer.press('Meta+Enter');
    await expect(thread.getByText('steered: also check b').last()).toBeVisible({ timeout: 20_000 });
    await expect(thread.getByTestId('runtime-queued')).toHaveCount(1);

    // ⋯ › View: Enter steers from now on (per device), ⌘↵ queues.
    await pickView(page, 'While working, messages steer');
    await composer.fill('now steer');
    await expect(primary).toHaveAttribute('data-delivery', 'steer');
    await expect(primary).toHaveAttribute('title', /⌘↵ queues/);
    await expect(composer).toHaveAttribute('placeholder', /./);
    await composer.press('Enter');
    await expect(thread.getByText('steered: now steer').last()).toBeVisible({ timeout: 20_000 });
    await composer.fill('then queue');
    await composer.press('Meta+Enter');
    await expect(thread.getByTestId('runtime-queued')).toHaveCount(2);
    expect(await page.evaluate(() => localStorage.getItem('otto_threads_prefs_v1'))).toContain('steer');
    // Stop from the small control ends the turn; the queue then drains.
    await stop.click();
    await expect(thread.getByText('echo: queued one').last()).toBeVisible({ timeout: 30_000 });
    await expect(thread.getByText('echo: then queue').last()).toBeVisible({ timeout: 30_000 });
    await expect(primary).toHaveAttribute('data-delivery', 'send');
    await expectNoHorizontalOverflow(page);
  });
}

test('claude: the / popup lists the agent’s own commands under its heading; choosing one types it for the agent', async ({ page }) => {
  test.setTimeout(90_000);
  const { thread } = await open(page, 'claude', 'Slash claude');
  await send(thread, 'hello'); // the agent is up and has published its commands
  const composer = thread.getByTestId('runtime-composer');
  await composer.fill('/');
  const pop = thread.locator('[data-slash-pop]');
  await expect(pop.getByTestId('slash-group')).toHaveText(['Otto', 'Send to Factory', 'Claude commands']);
  await expect(pop.locator('[data-source="agent"]')).toHaveText([/\/compact/]); // /review is Otto's here, so the agent's is left out
  await expect(pop.getByRole('option', { name: /\/review/ })).toHaveCount(1);
  await expectFullyInViewport(page, pop, 'slash popup');
  await composer.pressSequentially('comp');
  await expect(pop.getByTestId('slash-group')).toHaveText(['Claude commands']);
  await composer.press('Enter');
  await expect(composer).toHaveValue('/compact ');
  await composer.press('Enter');
  await expect(thread.getByText('echo: /compact').last()).toBeVisible({ timeout: 20_000 });
});

test('codex: its skills are its commands; one Otto takes itself is not offered twice', async ({ page }) => {
  test.setTimeout(90_000);
  const { thread } = await open(page, 'codex', 'Slash codex');
  await send(thread, 'hello');
  const composer = thread.getByTestId('runtime-composer');
  await composer.fill('/re');
  const pop = thread.locator('[data-slash-pop]');
  await expect(pop.getByRole('option', { name: /\/review/ })).toHaveCount(1);
  // Only the flows have a heading: no group of the agent's own is left.
  await expect(pop.getByTestId('slash-group')).toHaveText(['Send to Factory']);
});

test('↑ in an empty composer recalls sent prompts, ↓ goes back to the empty draft; an edit leaves history', async ({ page }) => {
  test.setTimeout(90_000);
  for (const provider of ['codex', 'claude'] as const) {
    const { thread } = await open(page, provider, `History ${provider}`);
    await send(thread, 'first prompt');
    await send(thread, 'second prompt');
    const composer = thread.getByTestId('runtime-composer');
    await composer.focus();
    await composer.press('ArrowUp');
    await expect(composer).toHaveValue('second prompt');
    await composer.press('ArrowUp');
    await expect(composer).toHaveValue('first prompt');
    await composer.press('ArrowDown');
    await expect(composer).toHaveValue('second prompt');
    await composer.press('ArrowDown');
    await expect(composer).toHaveValue('');
    // A draft of one's own keeps ↑ for the caret.
    await composer.fill('my draft');
    await composer.press('ArrowUp');
    await expect(composer).toHaveValue('my draft');
    // Recalled, then edited: ↑ is the caret's again.
    await composer.fill('');
    await composer.press('ArrowUp');
    await composer.press('End');
    await composer.pressSequentially('!');
    await composer.press('ArrowUp');
    await expect(composer).toHaveValue('second prompt!');
    // The / popup keeps its own ↑.
    await composer.fill('/');
    await composer.press('ArrowUp');
    await expect(composer).toHaveValue('/');
  }
});

/** A drag of `files` (name, type, bytes) entering and dropping on `target`. */
async function dropFiles(target: Locator, files: { name: string; type: string; text: string }[], stopAtOver = false): Promise<void> {
  await target.evaluate((el, { files, stopAtOver }) => {
    const dt = new DataTransfer();
    for (const f of files) dt.items.add(new File([f.text], f.name, { type: f.type }));
    const fire = (type: string) => el.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer: dt }));
    fire('dragenter');
    fire('dragover');
    if (!stopAtOver) fire('drop');
  }, { files, stopAtOver });
}

test('files dropped on the thread attach like a paste; an unsupported type is refused by name', async ({ page }) => {
  test.setTimeout(90_000);
  for (const provider of ['codex', 'claude'] as const) {
    const { thread } = await open(page, provider, `Drop ${provider}`);
    const box = thread.locator('.rt-composer');
    // Over the pane: only the composer lights up.
    await dropFiles(thread.locator('.rt-scroll'), [{ name: 'shot.png', type: 'image/png', text: 'png' }], true);
    await expect(box).toHaveAttribute('data-drop', '');
    await thread.locator('.rt-scroll').evaluate((el) => el.dispatchEvent(new DragEvent('dragleave', { bubbles: true, dataTransfer: (() => { const d = new DataTransfer(); d.items.add(new File(['x'], 'x.png', { type: 'image/png' })); return d; })() })));
    await expect(box).not.toHaveAttribute('data-drop', '');
    await dropFiles(thread.locator('.rt-scroll'), [{ name: 'shot.png', type: 'image/png', text: 'png' }]);
    await expect(thread.getByTestId('runtime-images')).toBeVisible();
    await expect(thread.getByTestId('runtime-images').getByRole('button', { name: 'Open shot.png' })).toHaveCount(1);
    await dropFiles(box, [{ name: 'notes.zip', type: 'application/zip', text: 'zip' }]);
    await expect(thread.getByTestId('runtime-attach-error')).toContainText('notes.zip not added: application/zip can’t be attached here');
    await expect(box).not.toHaveAttribute('data-drop', '');
  }
});

test('a terminal selection becomes an “Add to chat” context chip; nothing is sent, the draft stays', async ({ page }) => {
  test.setTimeout(120_000);
  const { thread } = await open(page, 'codex', 'Terminal chip');
  const composer = thread.getByTestId('runtime-composer');
  await composer.fill('/terminal');
  await composer.press('Enter');
  const drawer = page.locator('[data-testid^="thread-terminal-drawer-"]');
  await expect(drawer).toBeVisible({ timeout: 30_000 });
  const screen = drawer.locator('.xterm-screen');
  await expect(screen).toBeVisible({ timeout: 30_000 });
  await drawer.locator('.xterm').click();
  await page.keyboard.type('echo otto-selection-check\n');
  await composer.fill('keep this draft');
  const add = drawer.getByTestId('terminal-add-to-chat');
  await expect(add).toHaveCount(0);
  const box = (await screen.boundingBox())!;
  await page.mouse.move(box.x + 2, box.y + 4);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.6, box.y + 60, { steps: 8 });
  await page.mouse.up();
  await expect(add).toBeVisible();
  await expectFullyInViewport(page, add, 'Add to chat');
  await add.click();
  const chip = thread.getByTestId('runtime-context-chips');
  await expect(chip).toContainText(/Terminal · \d+ lines?/);
  await expect(composer).toHaveValue('keep this draft');
  await expect(thread.getByTestId('runtime-queued')).toHaveCount(0);
  await expect(thread.locator('.rt-user')).toHaveCount(0); // nothing was sent
});

test('codex: View › Tool calls hides successful (or all) calls; failures and replies always show', async ({ page }) => {
  test.setTimeout(120_000);
  const { thread } = await open(page, 'codex', 'Tool visibility');
  await send(thread, 'hello');
  const composer = thread.getByTestId('runtime-composer');
  await composer.fill('tool image');
  await composer.press('Enter');
  const okTool = thread.locator('[data-item-type="dynamic_tool"]');
  await expect(okTool).toHaveCount(1, { timeout: 30_000 });
  await expect(thread.getByTestId('runtime-send')).toHaveAttribute('data-delivery', 'send', { timeout: 30_000 });
  await composer.fill('fail');
  await composer.press('Enter');
  const failed = thread.locator('.rw.failed[data-item-type="command_execution"]');
  await expect(failed).toHaveCount(1, { timeout: 30_000 });
  await expect(thread.getByTestId('runtime-send')).toHaveAttribute('data-delivery', 'send', { timeout: 30_000 });

  await pickView(page, 'Tool calls: hide successful');
  await expect(okTool).toHaveCount(0);
  await expect(failed).toHaveCount(1);
  await expect(thread.getByText('echo: hello')).toBeVisible();
  await pickView(page, 'Tool calls: hide all');
  await expect(okTool).toHaveCount(0);
  await expect(failed).toHaveCount(1);
  expect(await page.evaluate(() => localStorage.getItem('otto_threads_prefs_v1'))).toContain('"tools":"none"');
  await pickView(page, 'Tool calls: show all');
  await expect(okTool).toHaveCount(1);
});

test('gemini (ACP, otto-fake-agent): Queue only — the button and ⌘↵ say it cannot steer; its commands; a reply', async ({ page }) => {
  test.setTimeout(120_000);
  const { thread } = await open(page, 'gemini', 'ACP composer');
  await send(thread, 'hello');
  const composer = thread.getByTestId('runtime-composer');
  // Its own slash commands under its heading (/review is Otto's here).
  await composer.fill('/');
  const pop = thread.locator('[data-slash-pop]');
  await expect(pop.getByTestId('slash-group')).toHaveText(['Otto', 'Send to Factory', /commands$/]);
  await expect(pop.locator('[data-source="agent"]')).toHaveText([/\/compact/]);
  await composer.fill('');
  // Working: Queue is the only mid-turn delivery, and the button says why.
  await composer.fill('hang');
  await composer.press('Enter');
  const primary = thread.getByTestId('runtime-send');
  const stop = thread.getByTestId('runtime-stop');
  await expect(stop).toBeVisible({ timeout: 20_000 });
  await pickView(page, 'While working, messages queue');
  await composer.fill('after the hang');
  await expect(primary).toHaveAttribute('data-delivery', 'queue');
  await expect(primary).toHaveAttribute('title', /can’t take a message mid-turn/);
  await composer.press('Meta+Enter');
  await expect(page.getByText(/can’t take a message mid-turn/).first()).toBeVisible();
  await expect(thread.getByTestId('runtime-queued')).toHaveCount(1);
  // The View choice "steer" still queues here.
  await pickView(page, 'While working, messages steer');
  await composer.fill('second');
  await expect(primary).toHaveAttribute('data-delivery', 'queue');
  await stop.click();
  await expect(thread.getByText('echo: after the hang').last()).toBeVisible({ timeout: 30_000 });
});

test('gemini (ACP): gated tool calls never fold or hide; ↑ recalls the prompt', async ({ page }) => {
  test.setTimeout(90_000);
  const { thread } = await open(page, 'gemini', 'ACP gated tools');
  const composer = thread.getByTestId('runtime-composer');
  await composer.fill('ask2');
  await composer.press('Enter');
  const dock = thread.getByTestId('runtime-attention');
  for (let i = 0; i < 2; i++) {
    await expect(dock).toBeVisible({ timeout: 20_000 });
    await dock.getByRole('button', { name: 'Allow once', exact: true }).click();
  }
  await expect(dock).toHaveCount(0, { timeout: 20_000 });
  await expect(thread.getByTestId('runtime-send')).toHaveAttribute('data-delivery', 'send', { timeout: 20_000 });
  // Answered approvals keep their calls in sight (one group line that opens),
  // never in a fold, and "hide all" keeps them.
  const group = thread.getByText('Used 2 tools');
  await expect(group).toBeVisible();
  await expect(thread.locator('[data-testid^="runtime-fold-"]')).toHaveCount(0);
  await pickView(page, 'Tool calls: hide all');
  await expect(group).toBeVisible();
  await composer.focus();
  await composer.press('ArrowUp');
  await expect(composer).toHaveValue('ask2');
});

test('the Threads terminal dock: a selection → “Add to chat” goes to the focused thread’s draft', async ({ page }) => {
  test.setTimeout(120_000);
  // A thread drawer and the workspace dock share the threads_terminal flag.
  // The drawer may still be running from the preceding case. Never target it.
  const terminals = async () => {
    const response = await ctx.get(`${base}/api/v1/workspaces/${wsId}/sessions`);
    expect(response.ok()).toBeTruthy();
    const rows = await response.json() as { id: string; archived?: boolean; meta?: { threads_terminal?: boolean; terminal_of?: string } }[];
    const live = rows.filter((s) => s.meta?.threads_terminal && !s.archived);
    return {
      dock: live.filter((s) => !s.meta?.terminal_of).map((s) => s.id),
      drawers: live.filter((s) => s.meta?.terminal_of).map((s) => s.id).sort(),
    };
  };
  const before = await terminals();
  expect(before.dock).toHaveLength(0);
  // The page's bottom terminal dock, open from the start (threadsChrome, per device).
  await page.addInitScript(() => localStorage.setItem('otto_threads_chrome_v1', JSON.stringify({ terminalOpen: true })));
  const { thread } = await open(page, 'codex', 'Dock chip');
  const dock = page.getByTestId('threads-terminal-dock');
  await expect(dock).toBeVisible({ timeout: 30_000 });
  const screen = dock.locator('.xterm-screen').first();
  await expect(screen).toBeVisible({ timeout: 30_000 });
  await dock.locator('.xterm').first().click();
  await page.keyboard.type('echo otto-dock-check\n');
  const composer = thread.getByTestId('runtime-composer');
  await composer.fill('dock draft stays');
  const add = dock.getByTestId('terminal-add-to-chat');
  await expect(add).toHaveCount(0);
  const box = (await screen.boundingBox())!;
  await page.mouse.move(box.x + 2, box.y + 4);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.6, box.y + 60, { steps: 8 });
  await page.mouse.up();
  await expect(add).toBeVisible();
  await expectFullyInViewport(page, add, 'Add to chat (dock)');
  await add.click();
  await expect(thread.getByTestId('runtime-context-chips')).toContainText(/Terminal · \d+ lines?/);
  await expect(composer).toHaveValue('dock draft stays');
  await expect(thread.locator('.rt-user')).toHaveCount(0);
  // A selection left in one terminal is not offered over the next one.
  await page.mouse.move(box.x + 2, box.y + 4);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.6, box.y + 60, { steps: 8 });
  await page.mouse.up();
  await expect(add).toBeVisible();
  await dock.getByRole('button', { name: 'New terminal' }).click();
  await expect(dock.locator('.ttd-tabs button')).toHaveCount(2, { timeout: 15_000 });
  const both = await terminals();
  expect(both.dock).toHaveLength(2);
  await expect(add).toHaveCount(0);
  // …nor after switching back to it, or killing the one it was made in.
  await dock.getByRole('button', { name: 'Terminal 1' }).click();
  await expect(dock.locator('.xterm-screen').first()).toBeVisible({ timeout: 30_000 });
  const box1 = (await dock.locator('.xterm-screen').first().boundingBox())!;
  for (const leave of ['Terminal 2', 'Kill the active terminal']) {
    await dock.locator('.xterm').first().click();
    await page.keyboard.type('echo otto-dock-again\n');
    await page.mouse.move(box1.x + 2, box1.y + 4);
    await page.mouse.down();
    await page.mouse.move(box1.x + box1.width * 0.6, box1.y + 60, { steps: 8 });
    await page.mouse.up();
    await expect(add).toBeVisible();
    await dock.getByRole('button', { name: leave }).click();
    if (leave === 'Kill the active terminal') {
      const confirm = page.getByRole('dialog', { name: 'Kill terminal' });
      await expect(confirm).toContainText('Terminal 1');
      await confirm.getByRole('button', { name: 'Kill', exact: true }).click();
      await expect(dock.locator('.ttd-tabs button')).toHaveCount(1);
    }
    await expect(add, leave).toHaveCount(0);
    if (leave === 'Terminal 2') await dock.getByRole('button', { name: 'Terminal 1' }).click();
  }
  // …nor after its terminal is removed elsewhere (another window, the API):
  // no click here blurs xterm, so only the dock itself can drop the selection.
  await expect(dock.locator('.xterm-screen').first()).toBeVisible({ timeout: 30_000 });
  const box2 = (await dock.locator('.xterm-screen').first().boundingBox())!;
  await dock.locator('.xterm').first().click();
  await page.keyboard.type('echo otto-dock-remote\n');
  await page.mouse.move(box2.x + 2, box2.y + 4);
  await page.mouse.down();
  await page.mouse.move(box2.x + box2.width * 0.6, box2.y + 60, { steps: 8 });
  await page.mouse.up();
  await expect(add).toBeVisible();
  const left = await terminals();
  expect(left.dock).toHaveLength(1);
  expect(both.dock).toContain(left.dock[0]);
  expect((await ctx.delete(`${base}/api/v1/sessions/${left.dock[0]}`)).ok()).toBeTruthy();
  await expect(dock.locator('.ttd-tabs button')).toHaveCount(0, { timeout: 15_000 });
  await expect(add, 'removed elsewhere').toHaveCount(0);
  expect(await terminals()).toEqual(before);
});

test('context meter: codex reports its window (fake: 7 of 1000 → 1 %); the details card has the same row', async ({ page }) => {
  test.setTimeout(90_000);
  const { thread } = await open(page, 'codex', 'Context meter codex');
  await expect(thread.getByTestId('runtime-context-meter')).toHaveCount(0); // nothing reported yet
  await send(thread, 'hi');
  const meter = thread.getByTestId('runtime-context-meter');
  await expect(meter).toBeVisible({ timeout: 20_000 });
  await expect(meter).toHaveAttribute('data-tone', 'ok');
  await expect(meter).toHaveAttribute('aria-label', /Context 1 % full: 7 of 1k tokens/);
  await meter.click();
  await expect(page.getByRole('menuitem', { name: /Context · 7 of 1k tokens/ })).toBeVisible();
  // codex publishes no compact command: no Compact entry.
  await expect(page.getByRole('menuitem', { name: /Compact/ })).toHaveCount(0);
  await page.keyboard.press('Escape');
  await page.getByTestId('open-side-panel').click();
  await expect(page.getByTestId('thread-details-card').getByTestId('details-context')).toContainText('1 %');
});

test('context meter: gemini (ACP usage_update) — percent of 1M; Compact inserts the agent’s /compact', async ({ page }) => {
  test.setTimeout(90_000);
  const { thread } = await open(page, 'gemini', 'Context meter ACP');
  await thread.getByTestId('runtime-composer').fill('usage');
  await thread.getByTestId('runtime-send').click();
  const meter = thread.getByTestId('runtime-context-meter');
  await expect(meter).toBeVisible({ timeout: 20_000 });
  await expect(meter).toHaveAttribute('aria-label', /Context 0 % full: 1\.2k of 1M tokens/);
  await meter.click();
  await page.getByRole('menuitem', { name: /Compact the conversation/ }).click();
  await expect(thread.getByTestId('runtime-composer')).toHaveValue('/compact');
});

test('context meter: claude without a reported window shows no meter', async ({ page }) => {
  test.setTimeout(90_000);
  const { thread } = await open(page, 'claude', 'Context meter claude');
  await send(thread, 'hi');
  await expect(thread.getByTestId('runtime-context-meter')).toHaveCount(0);
});

test('the dock\'s "Add to chat" forgets a selection made in the terminal tab you left', async ({ page }) => {
  test.setTimeout(120_000);
  await page.addInitScript(() => localStorage.setItem('otto_threads_chrome_v1', JSON.stringify({ terminalOpen: true })));
  await open(page, 'codex', 'Dock tab switch');
  const dock = page.getByTestId('threads-terminal-dock');
  const screen = dock.locator('.xterm-screen').first();
  await expect(screen).toBeVisible({ timeout: 30_000 });
  await dock.getByRole('button', { name: 'New terminal' }).click();
  const tabs = dock.locator('.ttd-tab');
  await expect(tabs).toHaveCount(2, { timeout: 30_000 });
  // Back on terminal 1: select some of its text.
  await tabs.first().click();
  await expect(screen).toBeVisible({ timeout: 30_000 });
  await dock.locator('.xterm').first().click();
  await page.keyboard.type('echo otto-first-tab\n');
  const box = (await screen.boundingBox())!;
  await page.mouse.move(box.x + 2, box.y + 4);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width * 0.6, box.y + 60, { steps: 8 });
  await page.mouse.up();
  const add = dock.getByTestId('terminal-add-to-chat');
  await expect(add).toBeVisible();
  // Switch to terminal 2 from the keyboard: terminal 1's text is not on offer there.
  await tabs.nth(1).focus();
  await page.keyboard.press('Enter');
  await expect(tabs.nth(1)).toHaveClass(/on/);
  await expect(add).toHaveCount(0);
});
