// Exercise what reaches the actual local drivers, and separately the display
// of terminal failures a provider can report. Every process is a fixture.
import { expect, test, type APIRequestContext, type Locator, type Page } from '@playwright/test';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { execFileSync } from 'node:child_process';
import { apiCtx, tempDir } from './seed.ts';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers.ts';
import { at, mockThread, TURNS } from './threadsReadingFixture.ts';
import { RUNTIME_PROVIDERS } from '../src/lib/providerRegistry.ts';

test.use({ serviceWorkers: 'block' });
let ctx: APIRequestContext;
let base: string;
let ws: string;
let cwd: string;
test.beforeAll(async () => {
  ({ ctx, base } = await apiCtx());
  cwd = realpathSync(tempDir('otto-e2e-thread-client-'));
  execFileSync('git', ['init', '--quiet', cwd]);
  writeFileSync(join(cwd, 'README.md'), '# Local fixture\n');
  const response = await ctx.post(base + '/api/v1/workspaces', { data: { name: 'Thread checks', root_path: cwd } });
  expect(response.ok(), await response.text()).toBeTruthy();
  ws = (await response.json()).id;
});
test.afterAll(async () => { await ctx?.dispose(); });
test.beforeEach(async ({ page }) => {
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.removeItem('otto_threads_prefs_v1');
    localStorage.removeItem('otto_threads_v1');
  }, ws);
  await page.setViewportSize({ width: 1280, height: 800 });
});

async function open(page: Page, provider: string): Promise<Locator> {
  const response = await ctx.post(base + '/api/v1/workspaces/' + ws + '/runtime-sessions', {
    data: { provider, cwd, title: 'Check client · ' + provider, access_mode: 'approval-required' },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  const id = (await response.json()).id;
  await page.goto('/#/threads/' + id);
  const thread = page.getByTestId('runtime-thread-' + id);
  await expect(thread.getByTestId('runtime-composer')).toBeVisible();
  return thread;
}

const code = { name: 'parser.ts', mimeType: 'text/plain', buffer: Buffer.from('export const version = "עץ";\n') };
async function send(page: Page, thread: Locator, text: string) {
  await thread.getByTestId('runtime-composer').fill(text);
  const posted = page.waitForRequest(r => r.method() === 'POST' && /\/runtime-sessions\/[^/]+\/prompt$/.test(r.url()));
  await thread.getByTestId('runtime-send').click();
  return (await posted).postDataJSON();
}

for (const provider of RUNTIME_PROVIDERS) {
  test(provider + ' receives reviewed text file contents through its own transport', async ({ page }) => {
    const thread = await open(page, provider);
    await thread.getByTestId('runtime-plus').click();
    const picked = page.waitForEvent('filechooser');
    await page.getByRole('menuitem', { name: /Attach text or code/ }).click();
    const chooser = await picked;
    expect(await chooser.element().getAttribute('accept')).toContain('.ts');
    await chooser.setFiles(code);
    await thread.getByRole('button', { name: 'View context parser.ts' }).click();
    const preview = page.getByRole('dialog', { name: 'Message context' });
    await expect(preview).toContainText('export const version');
    await page.keyboard.press('Escape');
    const posted = await send(page, thread, 'Read the attached code');
    expect(posted.text).toBe('Read the attached code\n\n--- Attached text file: parser.ts ---\n' + code.buffer.toString());
    expect(posted).not.toHaveProperty('images');
    expect(posted).not.toHaveProperty('files');
    await expect(thread.getByTestId('runtime-context-chips')).toHaveCount(0);
    await expect(thread.getByText(provider === 'pi' ? /Pi reply/ : /echo:/).last()).toBeVisible();
    await expect(thread.getByText(/export const version/).last()).toBeVisible();
    await expect(thread.getByTestId('runtime-failed')).toHaveCount(0);
    await page.getByTestId('threads-thread-menu').click();
    await page.locator('.ctx-menu').getByRole('menuitem', { name: 'View', exact: true }).click();
    await page.locator('.ctx-submenu').getByRole('menuitem', { name: 'Agent setup…' }).click();
    const setup = page.getByTestId('agent-setup');
    const transport = provider === 'claude' ? 'Stream JSON' : provider === 'codex' ? 'Codex app-server' : provider === 'pi' ? 'Pi RPC' : 'ACP';
    await expect(setup).toContainText(transport);
    await expect(setup).toContainText(cwd);
    await expect(setup).toContainText('Supervised');
    await expect(setup.getByTestId('agent-setup-input')).toContainText('Latest turn · Submitted');
    await expect(setup.getByTestId('agent-setup-input')).toContainText('Subagent instructions');
    await expect(setup.getByTestId('pending-agent-setup')).toHaveCount(0);
    await page.getByRole('button', { name: 'Done', exact: true }).last().click();
    await expect(setup).toBeHidden();
  });
}

test('turning off subagent instructions in Settings applies to an open conversation in another window', async ({ page, context }) => {
  const thread = await open(page, 'gemini');
  const settings = await context.newPage();
  await settings.goto('/#/settings/threads');
  const pref = settings.getByTestId('threads-pref-delegation');
  await expect(pref).toBeChecked();
  await pref.uncheck();
  await settings.reload();
  await expect(pref).not.toBeChecked();
  await settings.close();
  await page.bringToFront();
  const posted = await send(page, thread, 'What is mounted here?');
  expect(posted.skip_delegation_instructions).toBe(true);
  await expect(thread.getByText(/echo:/).last()).toBeVisible();
  await page.getByTestId('threads-thread-menu').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'View', exact: true }).click();
  await page.locator('.ctx-submenu').getByRole('menuitem', { name: 'Agent setup…' }).click();
  const input = page.getByTestId('agent-setup-input');
  await expect(input).toContainText('Latest turn · Submitted');
  await expect(input).toContainText('Supervised');
  await expect(input.getByText('None', { exact: true })).toBeVisible();
});

test('Plan and Code send only the task and never promote a supervised turn', async ({ page }) => {
  const thread = await open(page, 'codex');
  const planned = await send(page, thread, '/plan List the changes');
  expect(planned.text).toBe('List the changes');
  expect(planned.plan).toBe(true);
  expect(planned).not.toHaveProperty('access_mode');
  await expect(thread.getByText(/echo:/).last()).toBeVisible();
  await expect(thread.getByRole('button', { name: 'Plan', exact: true })).toHaveAttribute('aria-pressed', 'true');
  const coded = await send(page, thread, '/code Apply the changes');
  expect(coded.text).toBe('Apply the changes');
  expect(coded).not.toHaveProperty('plan');
  expect(coded).not.toHaveProperty('access_mode');
  await expect(thread.getByRole('button', { name: 'Plan', exact: true })).toHaveCount(0);
});

test('a refused /plan request stays in Plan on reload until the user chooses Code', async ({ page }) => {
  const thread = await open(page, 'codex');
  const posts: Record<string, unknown>[] = [];
  await page.route('**/api/v1/runtime-sessions/*/prompt', r => {
    posts.push(r.request().postDataJSON());
    return posts.length === 1 ? r.fulfill({ status: 409, json: { message: 'Request was not accepted' } }) : r.continue();
  });
  const saved = page.waitForResponse(r => r.request().method() === 'PUT' && r.url().endsWith('/draft') &&
    r.request().postDataJSON().draft.text === 'Check the sync queue');
  await send(page, thread, '/plan Check the sync queue');
  await expect(thread.getByRole('button', { name: 'Resend', exact: true })).toBeVisible();
  expect((await saved).ok()).toBe(true);
  await page.reload();
  const composer = thread.getByTestId('runtime-composer');
  await expect(composer).toHaveValue('Check the sync queue');
  await expect(thread.getByRole('button', { name: 'Plan', exact: true })).toHaveAttribute('aria-pressed', 'true');
  expect(posts).toHaveLength(1);
  const retried = await send(page, thread, await composer.inputValue());
  expect(retried.plan).toBe(true);
  expect(retried).not.toHaveProperty('access_mode');
  await expect(thread.getByText(/echo:/).last()).toBeVisible();
  const coded = await send(page, thread, '/code Apply the fix');
  expect(coded).not.toHaveProperty('plan');
  expect(coded).not.toHaveProperty('access_mode');
});

test('a failed Plan turn keeps its intent on Send again and Edit without absorbing an unrelated draft', async ({ page }) => {
  const id = 'plan-recovery';
  const turn = { ...TURNS[0], status: 'failed', input: { provider: 'claude', access_mode: 'approval-required', plan: true } };
  await mockThread(page, ws, id, [
    { id: 't1:user', turn_id: 't1', ordinal: 1, type: 'user_message', status: 'completed', text: 'Plan the migration', updated_at: at(2) },
    { id: 'err', turn_id: 't1', ordinal: 2, type: 'error', status: 'failed', failure: { class: 'provider_error', message: 'Service unavailable' }, updated_at: at(3) },
  ], [turn], cwd, true);
  const posts: Record<string, unknown>[] = [];
  await page.route('**/api/v1/runtime-sessions/' + id + '/prompt', r => {
    posts.push(r.request().postDataJSON());
    return r.fulfill({ status: 409, json: { message: 'Please retry' } });
  });
  await page.goto('/#/threads/' + id);
  const thread = page.getByTestId('runtime-thread-' + id);
  const composer = thread.getByTestId('runtime-composer');
  await composer.fill('My other change');
  await thread.getByTestId('runtime-turn-resend').click();
  await expect.poll(() => posts.length).toBe(1);
  expect(posts[0]).toMatchObject({ text: 'Plan the migration', plan: true });
  await expect(composer).toHaveValue('My other change');
  await composer.fill('');
  await thread.getByTestId('runtime-turn-edit').click();
  await expect(composer).toHaveValue('Plan the migration');
  await expect(thread.getByRole('button', { name: 'Plan', exact: true })).toHaveAttribute('aria-pressed', 'true');
  expect(posts).toHaveLength(1);
});

test('an @ mention resolves to the workspace file, and the actual draft reloads before sending', async ({ page }) => {
  const thread = await open(page, 'gemini');
  const composer = thread.getByTestId('runtime-composer');
  const saved = page.waitForResponse(r => r.request().method() === 'PUT' && r.url().endsWith('/draft') &&
    r.request().postDataJSON().draft.context.some((c: { label: string }) => c.label === 'parser.ts'));
  await composer.fill('Explain @READ');
  await page.getByTestId('at-mention-files').getByRole('option', { name: /README\.md/ }).first().click();
  const chips = thread.getByTestId('runtime-context-chips');
  await expect(chips).toContainText('README.md');
  await thread.getByTestId('runtime-attach').setInputFiles(code);
  expect((await saved).ok()).toBeTruthy();
  await page.reload();
  await expect(chips).toContainText('parser.ts');
  await expect(chips).toContainText('README.md');
  await expect(composer).toHaveValue(/Explain @README\.md/);
  const posted = await send(page, thread, await composer.inputValue());
  expect(posted.text).toContain('File path: ' + join(cwd, 'README.md'));
  expect(posted.text).toContain(code.buffer.toString());
  await expect(thread.getByText(/echo: Explain/).last()).toBeVisible();
});

for (const provider of ['gemini', 'agy', 'grok', 'muse', 'opencode']) {
  test(provider + ' asks before a command, cancels on Stop and accepts the next turn', async ({ page }) => {
    const thread = await open(page, provider);
    await send(page, thread, 'ask');
    const allow = thread.getByRole('button', { name: 'Allow once', exact: true });
    await expect(allow).toBeVisible();
    await expect(thread.getByText('allowed', { exact: true })).toHaveCount(0);
    await allow.click();
    await expect(thread.getByText('allowed', { exact: true })).toBeVisible();
    await expect(thread.getByTestId('runtime-send')).toBeVisible();
    await send(page, thread, 'hang');
    const stop = thread.getByTestId('runtime-stop');
    await expect(stop).toBeVisible();
    await stop.click();
    await expect(stop).toHaveCount(0);
    await send(page, thread, 'after stop');
    await expect(thread.getByText('echo: after stop').last()).toBeVisible();
    await expect(thread.getByTestId('runtime-failed')).toHaveCount(0);
  });
}

test('switching from Claude Plan to Pi requires a decision and preserves the draft', async ({ page }) => {
  const thread = await open(page, 'claude');
  const composer = thread.getByTestId('runtime-composer');
  await composer.fill('Review paths');
  await composer.press('Control+Shift+P');
  await thread.getByTestId('runtime-model').click();
  const picker = page.getByTestId('model-picker');
  await picker.getByTestId('model-picker-provider-pi').click();
  await picker.getByRole('option', { name: 'Default model', exact: true }).click();
  const blocked = thread.getByTestId('runtime-send-block');
  await expect(blocked).toContainText('Plan');
  await expect(thread.getByTestId('runtime-send')).toBeDisabled();
  await blocked.getByRole('button', { name: 'Leave Plan' }).click();
  await expect(composer).toHaveValue('Review paths');
  await expect(thread.getByTestId('runtime-send')).toBeEnabled();
});

test('an armed handoff keeps incompatible media visible, and /clear requires a choice', async ({ page }) => {
  // The local Codex fixture can read a saved PDF. Simulate a destination
  // that cannot take PDFs before its first handshake.
  await page.route('**/api/v1/meta', async route => {
    const response = await route.fetch();
    const meta = await response.json();
    meta.runtime_capabilities.codex.files = false;
    await route.fulfill({ response, json: meta });
  });
  const thread = await open(page, 'claude');
  await thread.getByTestId('runtime-attach').setInputFiles({ name: 'notes.pdf', mimeType: 'application/pdf', buffer: Buffer.from('%PDF-1.4\n') });
  await thread.getByTestId('runtime-composer').fill('Review the notes');
  await thread.getByTestId('runtime-model').click();
  const picker = page.getByTestId('model-picker');
  await picker.getByTestId('model-picker-provider-codex').click();
  await picker.getByRole('option', { name: 'Default model', exact: true }).click();
  const notice = thread.getByTestId('runtime-switch-notice');
  await expect(notice).toContainText('Codex with recent history');
  await expect(thread.getByTestId('runtime-send-block')).toContainText('notes.pdf');
  await expect(thread.getByTestId('runtime-send')).toBeDisabled();
  await thread.getByRole('button', { name: 'Remove notes.pdf' }).click();
  await expect(thread.getByTestId('runtime-send')).toBeEnabled();
  await thread.getByTestId('runtime-composer').fill('/clear');
  await thread.getByTestId('runtime-send').click();
  await expect(thread.getByTestId('runtime-send-block')).toContainText('shares recent messages');
  await notice.getByRole('button', { name: 'Cancel' }).click();
  await expect(thread.getByTestId('runtime-fresh-notice')).toBeVisible();
  await expect(thread.getByTestId('runtime-send-block')).toHaveCount(0);
});

test('terminal start is explicit, names permissions and opens the selected agent as an interactive PTY', async ({ page }) => {
  await page.goto('/#/threads/new');
  const stage = page.getByTestId('new-thread-stage');
  const text = 'review the parser';
  await stage.getByTestId('picker-agent').click();
  await page.getByTestId('model-picker-provider-codex').click();
  await page.keyboard.press('Escape');
  await stage.getByTestId('new-thread-input').fill(text);
  await stage.getByTestId('new-thread-attach-input').setInputFiles(code);
  await expect(stage.getByTestId('runtime-context-chips')).toContainText('parser.ts');
  async function choose() {
    await stage.getByTestId('new-thread-attach').click();
    await page.getByRole('menuitem', { name: 'Start in terminal…' }).click();
  }
  await choose();
  await expect(page.getByTestId('stage-terminal-review')).toContainText(/permissions|without asking/);
  await page.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(stage.getByTestId('new-thread-input')).toHaveValue(text);
  await choose();
  const opened = page.waitForResponse(r => r.request().method() === 'POST' && r.url().endsWith('/sessions/open'));
  await page.getByRole('button', { name: 'Start terminal', exact: true }).click();
  const response = await opened;
  expect(response.ok(), await response.text()).toBeTruthy();
  const posted = response.request().postDataJSON();
  expect(posted.provider).toBe('codex');
  expect(posted.prompt).toContain('export const version');
  expect(posted.meta.terminal_thread).toBe(true);
  expect(posted.meta.surface).toBe('threads');
  await expect(page.getByTestId('thread-agent-terminal').locator('.xterm-screen').first()).toBeVisible();
  await expect(page.getByTestId('runtime-composer')).toHaveCount(0);
  await page.reload();
  await expect(page.getByTestId('thread-agent-terminal').locator('.xterm-screen').first()).toBeVisible();
});

async function shot(page: Page, label: string): Promise<void> {
  if (!process.env.OTTO_E2E_SHOTS) return;
  const dir = join(process.env.OTTO_E2E_SHOTS, 'thread-client');
  mkdirSync(dir, { recursive: true });
  await page.screenshot({ path: join(dir, label + '.png'), animations: 'disabled' });
}

test('workspace references require review, send edited excerpts and preserve a cancelled draft', async ({ page }) => {
  const notes = join(cwd, 'notes');
  mkdirSync(notes, { recursive: true });
  writeFileSync(join(notes, 'Runbook.md'), '# Runbook\nKeep the lockfile.\n');
  const vaults = base + '/api/v1/workspaces/' + ws + '/vault/vaults';
  const added = await ctx.post(vaults, { data: { name: 'Team docs', root_path: notes } });
  expect(added.ok(), await added.text()).toBeTruthy();
  const statusPath = vaults + '/' + (await added.json()).id + '/status';
  await expect.poll(async () => (await (await ctx.get(statusPath)).json()).notes).toBeGreaterThan(0);
  const other = await open(page, 'claude');
  const prior = (await other.getAttribute('data-testid'))!.slice('runtime-thread-'.length);
  await send(page, other, 'Preserve the conversation.');
  await expect(other.getByText(/echo:/).last()).toBeVisible();
  const thread = await open(page, 'gemini');
  const composer = thread.getByTestId('runtime-composer');
  const dialog = page.getByRole('dialog', { name: 'Add workspace context' });
  const excerpt = dialog.getByRole('textbox', { name: 'Context to attach' });
  const save = dialog.getByRole('button', { name: 'Add to draft' });
  let sent = 0;
  page.on('request', r => { if (r.method() === 'POST' && r.url().endsWith('/prompt')) sent++; });
  async function choose(token: string) {
    await composer.fill('Review these ' + token);
    await thread.getByTestId('runtime-send').click();
    await expect(dialog).toBeVisible();
    await expectFullyInViewport(page, dialog);
  }
  await choose('@thread:' + prior);
  await dialog.getByRole('button', { name: /Check client · claude/ }).click();
  await expect(excerpt).toHaveValue(/Preserve the conversation/);
  await excerpt.fill('Revised requirements');
  await shot(page, 'context-thread');
  await save.click();
  await expect(composer).toHaveValue('Review these');
  await choose('@git:diff');
  await dialog.getByRole('button', { name: /README.md/ }).click();
  await expect(excerpt).toHaveValue(/Local fixture/);
  await save.click();
  await choose('@vault');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(composer).toHaveValue('Review these @vault');
  await choose('@vault');
  await dialog.getByRole('searchbox', { name: 'Find context' }).fill('Runbook');
  await dialog.getByRole('button', { name: /Runbook/ }).click();
  await expect(excerpt).toHaveValue(/Keep the lockfile/);
  await save.click();
  await expect(composer).toHaveValue('Review these');
  expect(sent).toBe(0);
  const prompt = await send(page, thread, await composer.inputValue());
  expect(prompt.text).toContain('Revised requirements');
  expect(prompt.text).toContain('Local fixture');
  expect(prompt.text).toContain('Keep the lockfile');
  expect(prompt.text).not.toMatch(/Preserve the conversation|@git:diff|@vault|@thread:/);
  expect(sent).toBe(1);
});

test('Agent setup retries a missing history page and keeps an older model separate from the current agent', async ({ page }) => {
  const id = 'setup-pages';
  await mockThread(page, ws, id, [], []);
  let reads = 0;
  await page.route('**/api/v1/runtime-sessions/' + id + '/events**', r => {
    const cursor = new URL(r.request().url()).searchParams.get('before_turn_ordinal');
    if (cursor && cursor !== '2') return r.fulfill({ status: 400 });
    if (cursor && ++reads === 1) return r.fulfill({ status: 429, json: { message: 'Try again later' } });
    const n = cursor ? 1 : 2;
    const turn = cursor ? { ...TURNS[0], model: 'early-model' } : {
      ...TURNS[0], id: 't2', ordinal: 2, model: 'recent-model',
      input: { provider: 'claude', access_mode: 'approval-required', delegation_instructions: true },
    };
    return r.fulfill({ json: { kind: 'snapshot', snapshot_sequence: 3, snapshot: {
      provider_session: { status: 'ready', cwd, model: null, updated_at: at(134), last_error: null },
      provider_thread: null, runtime_requests: [], plans: [], turns: [turn],
      older_turns: n - 1, oldest_turn_ordinal: n, has_older: !cursor,
      turn_items: [{ id: turn.id + ':user', turn_id: turn.id, ordinal: n, type: 'user_message',
        text: 'Review part ' + n, status: 'completed', updated_at: at(n) }],
    } } });
  });
  await page.goto('/#/threads/' + id);
  await page.getByTestId('runtime-composer').fill('Unsaved text');
  await page.getByTestId('threads-thread-menu').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'View', exact: true }).click();
  await page.locator('.ctx-submenu').getByRole('menuitem', { name: 'Agent setup…' }).click();
  const receipt = page.getByTestId('agent-setup-input');
  await expect(receipt).toContainText('recent-model');
  await receipt.getByRole('button', { name: 'Previous turn' }).click();
  await receipt.getByRole('button', { name: 'Retry' }).click();
  await expect(receipt).toContainText('early-model');
  await expect(receipt).toContainText('No input details');
  await expect(receipt).not.toContainText('Subagent instructions');
  await receipt.getByRole('button', { name: 'Next turn' }).click();
  await expect(receipt).toContainText('Subagent instructions');
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('runtime-composer')).toHaveValue('Unsaved text');
  expect(reads).toBe(2);
});

for (const mode of ['light', 'dark', 'warm-phone'] as const) {
  test(mode + ' · Agent setup distinguishes the last turn from the next message and opens tools', async ({ page }) => {
    if (mode === 'warm-phone') await page.setViewportSize({ width: 390, height: 670 });
    await page.addInitScript(look => {
      localStorage.setItem('otto_theme', look === 'warm-phone' ? 'warm' : 'native');
      localStorage.setItem('otto_scheme', look === 'light' ? 'light' : 'dark');
      if (look === 'warm-phone') localStorage.setItem('otto_direction', 'rtl');
    }, mode);
    const id = 'setup-' + mode;
    await mockThread(page, ws, id, [
      { id: 't1:user', turn_id: 't1', ordinal: 1, type: 'user_message', status: 'completed', text: 'Check the sync queue.', updated_at: at(1) },
      { id: 'first', turn_id: 't1', ordinal: 2, type: 'assistant_message', status: 'completed', text: 'It discards edits on reconnect.', updated_at: at(23), streaming: false },
      { id: 't2:user', turn_id: 't2', ordinal: 3, type: 'user_message', status: 'completed', text: 'Keep unsent changes on disk.', updated_at: at(45) },
      { id: 'answer', turn_id: 't2', ordinal: 4, type: 'assistant_message', status: 'completed', text: 'The sync fix is ready for review.', updated_at: at(134), streaming: false },
    ], [
      { ...TURNS[0], model: 'analysis-model', effort: 'high', completed_at: at(23),
        input: { provider: 'gemini', access_mode: 'approval-required', workspace_text: true } },
      { ...TURNS[0], id: 't2', ordinal: 2, started_at: at(45), model: 'review-model', effort: 'minimal',
        input: { provider: 'claude', access_mode: 'approval-required', history_handoff: true } },
    ], '/tmp/harbor/worktrees/fix-sync', true);
    await page.goto('/#/threads/' + id);
    const composer = page.getByTestId('runtime-composer');
    await composer.fill('/plan');
    await page.getByTestId('runtime-send').click();
    await composer.fill('Review the sync changes');
    if (mode === 'dark') {
      await page.keyboard.press('Meta+k');
      const palette = page.getByTestId('floating-bar');
      await palette.getByRole('combobox').fill('Agent setup for this thread');
      await palette.getByRole('option').filter({ hasText: 'Agent setup for this thread' }).first().click();
    } else {
      await page.getByTestId('threads-thread-menu').click();
      const view = page.locator('.ctx-menu').getByRole('menuitem', { name: 'View', exact: true });
      if (mode === 'warm-phone') {
        // A pointer can open the flyout before the click lands. It must
        // never move a child action underneath the parent's click target.
        await view.hover();
        await expectFullyInViewport(page, page.locator('.ctx-submenu'));
        expect(await view.evaluate(el => {
          const r = el.getBoundingClientRect();
          return el.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2));
        })).toBe(true);
      }
      await view.click();
      await page.locator('.ctx-submenu').getByRole('menuitem', { name: 'Agent setup…' }).click();
    }
    const dialog = page.getByRole('dialog', { name: 'Agent setup' });
    const receipt = dialog.getByTestId('agent-setup-input');
    await expect(receipt).toContainText('review-model · Minimal');
    await expect(receipt).toContainText('Conversation handoff');
    await expect(dialog.getByTestId('pending-agent-setup')).toContainText('Plan');
    await expectFullyInViewport(page, dialog);
    await expectNoHorizontalOverflow(page);
    await shot(page, 'agent-setup-' + mode);
    const previous = receipt.getByRole('button', { name: 'Previous turn' });
    const next = receipt.getByRole('button', { name: 'Next turn' });
    await expect(next).toBeDisabled();
    await previous.click();
    await expect(previous).toBeDisabled();
    await expect(receipt).toContainText('Turn 1 · Submitted');
    await expect(receipt).toContainText('analysis-model · High');
    await expect(receipt).toContainText('Workspace text');
    await expect(receipt).not.toContainText('Conversation handoff');
    await expectFullyInViewport(page, previous);
    await expectNoHorizontalOverflow(page);
    await next.click();
    await expect(receipt).toContainText('Latest turn · Submitted');
    await expect(receipt).toContainText('review-model · Minimal');
    await dialog.getByRole('button', { name: 'MCP servers…' }).click();
    await expect(page.getByRole('dialog', { name: 'MCP servers' })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(composer).toHaveValue('Review the sync changes');
  });

  test(mode + ' · the start composer previews workspace context and returns to an editable draft', async ({ page }) => {
    if (mode === 'warm-phone') await page.setViewportSize({ width: 390, height: 844 });
    await page.addInitScript(look => {
      localStorage.setItem('otto_theme', look === 'warm-phone' ? 'warm' : 'native');
      localStorage.setItem('otto_scheme', look === 'light' ? 'light' : 'dark');
      if (look === 'warm-phone') localStorage.setItem('otto_direction', 'rtl');
    }, mode);
    await open(page, 'codex');
    await page.goto('/#/threads/new');
    const stage = page.getByTestId('new-thread-stage');
    await stage.getByTestId('new-thread-input').fill('Explain this change');
    await stage.getByTestId('new-thread-attach').click();
    await page.getByRole('menuitem', { name: /Add workspace context/ }).click();
    const dialog = page.getByRole('dialog', { name: 'Add workspace context' });
    await expectFullyInViewport(page, dialog);
    await dialog.getByRole('button', { name: /README.md/ }).click();
    await expect(dialog.getByRole('textbox', { name: 'Context to attach' })).toHaveValue(/Local fixture/);
    await expectFullyInViewport(page, dialog);
    await expectNoHorizontalOverflow(page);
    await shot(page, 'chooser-' + mode);
    await dialog.getByRole('button', { name: 'Add to draft' }).click();
    await expect(stage.getByTestId('runtime-context-chips')).toContainText('README.md');
    await expect(stage.getByTestId('new-thread-input')).toHaveValue('Explain this change');
  });

  test(mode + ' · restarting with a reviewed excerpt preserves the failed request and sends only on confirmation', async ({ page }) => {
    const id = 'recovery-' + mode;
    if (mode === 'warm-phone') await page.setViewportSize({ width: 390, height: 844 });
    await page.addInitScript(look => {
      localStorage.setItem('otto_theme', look === 'warm-phone' ? 'warm' : 'native');
      localStorage.setItem('otto_scheme', look === 'light' ? 'light' : 'dark');
      if (look === 'warm-phone') localStorage.setItem('otto_direction', 'rtl');
    }, mode);
    const items = [
      { type: 'user_message', text: 'Preserve local edits across reloads.' },
      { type: 'assistant_message', text: 'The retry queue is stored in memory.', streaming: false, message_id: 'reply' },
      { type: 'user_message', text: 'Make the queue persistent.', turn_id: 't2' },
      { type: 'error', status: 'failed', turn_id: 't2', failure: { class: 'provider_error', message: 'Could not resume the earlier conversation' } },
    ].map((entry, ordinal) => ({ id: 'm' + ordinal, ordinal, status: 'completed', turn_id: 't1', title: null, started_at: at(2 * ordinal), updated_at: at(2 * ordinal), completed_at: at(2 * ordinal), ...entry }));
    await mockThread(page, ws, id, items, [...TURNS, { ...TURNS[0], id: 't2', ordinal: 2, status: 'failed' }]);
    const posts: Record<string, unknown>[] = [];
    await page.route('**/api/v1/runtime-sessions/' + id + '/prompt', r => {
      posts.push(r.request().postDataJSON());
      return r.fulfill({ json: { turn_id: 't3', sequence: 4 } });
    });
    await page.goto('/#/threads/' + id);
    const thread = page.getByTestId('runtime-thread-' + id);
    const failure = thread.getByTestId('runtime-failed');
    await expect(failure).toHaveAttribute('data-cause', 'resume');
    await failure.getByRole('button', { name: 'Start fresh…' }).click();
    const review = page.getByRole('dialog');
    const excerpt = review.getByRole('textbox', { name: 'Recent messages' });
    await expect(excerpt).toHaveValue(/retry queue is stored in memory/);
    await expect(excerpt).not.toHaveValue(/Make the queue persistent/);
    await expectFullyInViewport(page, review.getByRole('button', { name: 'Add to draft' }), 'confirm');
    await expectNoHorizontalOverflow(page);
    await shot(page, 'recovery-' + mode);
    await excerpt.fill('Previous conclusion — store the pending edits locally.');
    await review.getByRole('button', { name: 'Add to draft' }).click();
    await expect(thread.getByTestId('runtime-context-chips')).toContainText('Recent messages');
    await expect(thread.getByTestId('runtime-fresh-notice')).toBeVisible();
    await expect(thread.getByTestId('runtime-composer')).toHaveValue('Make the queue persistent.');
    expect(posts.length).toBe(0);
    await shot(page, 'prepared-' + mode);
    await thread.getByTestId('runtime-send').click();
    await expect.poll(() => posts.length).toBe(1);
    expect(posts[0].fresh_context).toBe(true);
    expect(posts[0].text).toContain('Previous conclusion');
    expect(posts[0].text).not.toContain('stored in memory');
    expect(posts[0]).not.toHaveProperty('provider');
  });
}
