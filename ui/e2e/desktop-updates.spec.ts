// Desktop updates UI (lib/stores/updates.svelte.ts, shell/UpdateRow|UpdateDialog,
// Settings ▸ Updates) against a mocked desktop shell: `invoke` and the
// `otto://update` / `otto://menu` events are faked here, the daemon's
// restart-impact count is routed. Light and dark.
import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedShellSession, seedWorkspace } from './seed';

// Review screenshots land in the test's output folder (update-<state>-<scheme>.png).
const shot = async (page: Page, name: string) => {
  await page.screenshot({ path: test.info().outputPath(`update-${name}.png`), animations: 'disabled' });
};

type Fx = {
  calls: { command: string; args: Record<string, unknown> }[];
  state: Record<string, unknown>;
  emit: (event: string, payload: unknown) => void;
};

const NOTES = [
  '### What’s new',
  '- **IDE** tabs survive a restart',
  '- See [the changelog](https://github.com/itzikiusa/otto_os/releases)',
  '<script>window.__pwned = 1</script><img src=x onerror="window.__pwned = 2">',
].join('\n');

async function shell(page: Page, init: { state: Record<string, unknown>; rail?: boolean; scheme: string }) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(({ wsId, init }) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_rail_expanded', init.rail ? '0' : '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_scheme', init.scheme);
    const callbacks = new Map<number, (value: unknown) => void>();
    const listeners = new Map<string, number[]>();
    let id = 0;
    const fx: Fx = {
      calls: [],
      state: init.state,
      emit(event, payload) {
        // A quick update_check reads the same state the shell just broadcast.
        if (event === 'otto://update') this.state = payload as Fx['state'];
        for (const h of listeners.get(event) ?? []) callbacks.get(h)?.({ event, id: 0, payload });
      },
    };
    Object.assign(window, {
      __upd: fx,
      __OTTO_WIN__: 'main',
      __OTTO_EVENTS__: { unregisterListener() {} },
      __OTTO_DESKTOP__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback(cb: (value: unknown) => void) { callbacks.set(++id, cb); return id; },
        unregisterCallback(key: number) { callbacks.delete(key); },
        convertFileSrc: (p: string) => p,
        async invoke(command: string, args: Record<string, unknown> = {}) {
          fx.calls.push({ command, args });
          if (command === 'plugin:event|listen') {
            const ev = String(args.event);
            listeners.set(ev, [...(listeners.get(ev) ?? []), Number(args.handler)]);
            return ++id;
          }
          if (command === 'windows_registry') return ['main'];
          if (command === 'update_state') return fx.state;
          if (command === 'update_skip') {
            // The shell's apply_skip (updater/mod.rs): skip parks the offered version at idle;
            // unskip while an update is known offers it again.
            const s: Record<string, unknown> = { ...fx.state, skipped: (args.version as string | null) ?? null };
            if (s.phase === 'available' && s.skipped === s.version) s.phase = 'idle';
            else if (s.phase === 'idle' && s.skipped === null && s.version) s.phase = 'available';
            return (fx.state = s);
          }
          if (command === 'update_set_auto') return (fx.state = { ...fx.state, auto_install: !!args.on });
          if (command === 'update_set_prereleases') return (fx.state = { ...fx.state, prereleases: !!args.on });
          if (command === 'update_download') return fx.state;
          if (command === 'update_check') return fx.state;
          return null;
        },
      },
    });
  }, { wsId: workspace, init });
}

const fx = (page: Page) => ({
  emit: (payload: unknown) => page.evaluate((p) => (window as unknown as { __upd: Fx }).__upd.emit('otto://update', p), payload),
  menu: (id: string) => page.evaluate((m) => (window as unknown as { __upd: Fx }).__upd.emit('otto://menu', m), id),
  calls: (command: string) => page.evaluate((c) => (window as unknown as { __upd: Fx }).__upd.calls.filter((x) => x.command === c), command),
  set: (patch: Partial<Pick<Fx, 'state'>>) => page.evaluate((p) => Object.assign((window as unknown as { __upd: Fx }).__upd, p), patch),
});

const AVAILABLE = {
  phase: 'available', current: '0.5.3', version: '0.5.4', channel: 'release', notes: NOTES, date: '2026-11-25T09:00:00Z',
  size: 131_000_000, received: 0, last_check: 1_795_600_000, auto_install: false, skipped: null,
  release_url: 'https://github.com/itzikiusa/otto_os/releases/tag/v0.5.4',
};

for (const scheme of ['light', 'dark'] as const) {
  test(`update flow: row → notes → download → restart with what ends (${scheme})`, async ({ page }) => {
    await shell(page, { state: AVAILABLE, scheme });
    let impactCalls = 0;
    await page.route('**/api/v1/system/restart-impact', (r) => {
      impactCalls++;
      return r.fulfill({ json: { keeps: [{ kind: 'sessions', label: 'agent and shell sessions', count: 4 }], ends: [{ kind: 'connection_terminals', label: 'connection terminals', count: 2, detail: ['prod-db', 'k8s exec'] }] } });
    });
    await page.goto('/#/agents');
    const row = page.locator('.navigator [data-testid="update-row"]');
    await expect(row).toHaveText(/Update to 0\.5\.4/, { timeout: 30_000 });
    // Above Help, in the footer.
    const [rowBox, helpBox] = await Promise.all([row.boundingBox(), page.locator('.nav-foot button[title="Help"]').boundingBox()]);
    expect(rowBox!.y).toBeLessThan(helpBox!.y);
    await shot(page, `sidebar-available-${scheme}`);

    await row.click();
    const dialog = page.getByTestId('update-dialog');
    await expect(page.getByRole('dialog', { name: 'Otto 0.5.4' })).toBeVisible();
    await expect(dialog).toContainText('You have 0.5.3');
    await expect(dialog).toContainText('125 MB');
    const notes = page.getByTestId('update-notes');
    await expect(notes.locator('strong')).toHaveText('IDE');
    // Untrusted notes: no script, no event handlers; links go to the system browser.
    await expect(notes.locator('script, img')).toHaveCount(0);
    expect(await notes.innerHTML()).not.toContain('onerror');
    expect(await page.evaluate(() => (window as unknown as { __pwned?: number }).__pwned)).toBeUndefined();
    await shot(page, `dialog-available-${scheme}`);
    await notes.getByRole('link', { name: 'the changelog' }).click();
    await expect.poll(async () => (await fx(page).calls('plugin:opener|open_url')).map((c) => c.args.url)).toEqual(['https://github.com/itzikiusa/otto_os/releases']);

    await page.getByTestId('update-primary').click();
    await expect.poll(async () => (await fx(page).calls('update_download')).length).toBe(1);
    await fx(page).emit({ ...AVAILABLE, phase: 'downloading', received: 55_020_000 });
    await expect(page.getByTestId('update-primary')).toHaveText('Downloading… 42 %');
    await expect(page.getByTestId('update-primary')).toBeDisabled();
    await expect(row).toHaveText(/Downloading… 42 %/);
    await shot(page, `dialog-downloading-${scheme}`);

    await fx(page).emit({ ...AVAILABLE, phase: 'staged' });
    await expect(page.getByTestId('restart-impact')).toContainText('Keeps running: 4 agent and shell sessions.');
    await expect(page.getByTestId('restart-impact')).toContainText('Ends: 2 connection terminals (prod-db, k8s exec).');
    await expect(page.getByTestId('update-primary')).toHaveText('Restart and end 2');
    // Staged: the row gives way to the footer's Restart button.
    await expect(row).toHaveCount(0);
    await expect(page.locator('.navigator [data-testid="update-restart"]')).toHaveAccessibleName('Restart to update to 0.5.4');
    await shot(page, `dialog-staged-${scheme}`);
    expect(impactCalls).toBe(1);

    // Something ends: one more, attributed confirm. Cancel restarts nothing.
    await page.getByTestId('update-primary').click();
    const confirm = page.getByRole('dialog', { name: 'Restart to update to 0.5.4?' });
    await expect(confirm).toContainText('Restarting Otto ends: 2 connection terminals (prod-db, k8s exec)');
    await shot(page, `restart-confirm-${scheme}`);
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    expect(await fx(page).calls('update_restart')).toHaveLength(0);
    await page.getByTestId('update-primary').click();
    await page.getByRole('dialog', { name: 'Restart to update to 0.5.4?' }).getByRole('button', { name: 'Restart and end 2' }).click();
    await expect.poll(async () => (await fx(page).calls('update_restart')).length).toBe(1);
    await expect(page.getByTestId('update-primary')).toHaveText('Restarting…');
  });

  test(`Check for Updates… menu: checking, up to date, offline with Retry, source build (${scheme})`, async ({ page }) => {
    const UP = { phase: 'up_to_date', current: '0.5.3', channel: 'release', last_check: 1_795_600_000 };
    await shell(page, { state: UP, scheme });
    await page.goto('/#/agents');
    await expect(page.locator('.navigator')).toBeVisible({ timeout: 30_000 });
    await expect(page.getByTestId('update-row')).toHaveCount(0);
    await expect.poll(async () => (await fx(page).calls('plugin:event|listen')).some((c) => c.args.event === 'otto://menu')).toBe(true);
    // The shell answers the menu item: it starts the check and tells the window.
    await fx(page).emit({ ...UP, phase: 'checking' });
    await fx(page).menu('check-updates');
    await expect(page.getByRole('dialog', { name: 'Checking for updates…' })).toBeVisible();
    await expect(page.getByTestId('update-primary')).toBeDisabled();
    await shot(page, `checking-${scheme}`);
    await fx(page).emit(UP);
    await expect(page.getByRole('dialog', { name: 'You’re up to date' })).toContainText('Otto 0.5.3 is the newest version.');
    expect(await fx(page).calls('update_check'), 'the shell already checks; the menu does not check twice').toHaveLength(0);
    await shot(page, `uptodate-${scheme}`);
    await page.getByTestId('update-primary').click();
    await expect(page.getByTestId('update-dialog')).toHaveCount(0);

    await fx(page).menu('check-updates');
    await fx(page).emit({ ...UP, phase: 'error', error: 'You’re offline — Otto couldn’t reach github.com', error_kind: 'offline' });
    const dialog = page.getByTestId('update-dialog');
    await expect(dialog).toContainText('Couldn’t check for updates');
    await expect(dialog).toContainText('You’re offline');
    await shot(page, `offline-${scheme}`);
    await fx(page).set({ state: AVAILABLE });
    await dialog.getByRole('button', { name: 'Retry' }).click();
    await expect(page.getByRole('dialog', { name: 'Otto 0.5.4' })).toBeVisible();
    expect(await fx(page).calls('update_check')).toHaveLength(1);
    await page.getByRole('button', { name: 'Later' }).click();

    await fx(page).menu('check-updates');
    await fx(page).emit({ phase: 'idle', current: '0.5.3', channel: 'source' });
    await expect(page.getByTestId('update-dialog')).toContainText('This is a source build — updates come from git.');
    await shot(page, `source-${scheme}`);
    await expect(page.getByTestId('update-row')).toHaveCount(0);
  });;
}

test('⋯ skips the version (row hides), Settings ▸ Updates unskips it and toggles automatic download', async ({ page }) => {
  await shell(page, { state: AVAILABLE, scheme: 'light' });
  await page.goto('/#/agents');
  await page.locator('.navigator [data-testid="update-row"]').click({ timeout: 30_000 });
  await page.getByTestId('update-more').click();
  await expect(page.getByRole('menuitemcheckbox', { name: /Install updates automatically/ })).toHaveAttribute('aria-checked', 'false');
  await shot(page, 'more-menu-light');
  await page.getByRole('menuitem', { name: 'View release on GitHub' }).click();
  await expect.poll(async () => (await fx(page).calls('plugin:opener|open_url')).map((c) => c.args.url)).toEqual(['https://github.com/itzikiusa/otto_os/releases/tag/v0.5.4']);
  await page.getByTestId('update-more').click();
  await page.getByRole('menuitem', { name: 'Skip this version' }).click();
  await expect(page.getByTestId('update-dialog')).toHaveCount(0);
  await expect(page.getByTestId('update-row')).toHaveCount(0);

  await page.goto('/#/settings/updates');
  const card = page.getByTestId('updates-settings');
  await expect(card).toContainText('Otto 0.5.3');
  await expect(card).toContainText('Release build · last checked:');
  await expect(card).toContainText('Otto 0.5.4 isn’t offered in the sidebar.');
  await shot(page, 'settings-light');
  await card.getByRole('switch', { name: 'Install updates automatically' }).click();
  await expect.poll(async () => (await fx(page).calls('update_set_auto')).map((c) => c.args.on)).toEqual([true]);
  await card.getByRole('switch', { name: 'Include release candidates' }).click();
  await expect.poll(async () => (await fx(page).calls('update_set_prereleases')).map((c) => c.args.on)).toEqual([true]);
  expect((await fx(page).calls('update_skip')).map((c) => c.args.version)).toEqual(['0.5.4']);
  expect(await page.evaluate(() => (window as unknown as { __upd: Fx }).__upd.state.phase), 'the shell parks a skipped version at idle').toBe('idle');
  await card.getByRole('button', { name: 'Unskip' }).click();
  await expect(card).not.toContainText('isn’t offered');
  await expect(page.locator('.navigator [data-testid="update-row"]')).toHaveText(/Update to 0\.5\.4/);
});

test('a deferred restart stays quiet after relaunch and Settings clears background failures on recovery', async ({ page }) => {
  const now = Math.floor(Date.now() / 1000);
  const staged = { ...AVAILABLE, phase: 'staged' };
  await shell(page, {
    scheme: 'dark',
    state: {
      ...staged,
      restart_deferral: { version: staged.version, until_epoch_secs: now + 3600, set_at: now, reason: 'for_hours' },
      failure_history: {
        consecutive_failures: 2,
        explanation: 'Two background checks failed.',
        remediation: 'Check your connection and try again.',
      },
    },
  });
  await page.goto('/#/settings/updates');
  const warning = page.getByTestId('updates-background-failure');
  await expect(warning).toContainText('Two background checks failed.');
  await expect(warning).toContainText('Check your connection and try again.');
  const reminder = page.locator('.navigator [data-testid="update-restart"]');
  await expect(reminder).toHaveCount(0);
  await expect(page.getByTestId('updates-staged-row').getByRole('button', { name: /Restart to update/ })).toBeEnabled();
  await fx(page).emit(staged);
  await expect(warning).toHaveCount(0);
  await expect(reminder).toBeVisible();
});

test('after relaunch: a rolled-back update shows inline in the collapsed rail; a good one toasts', async ({ page }) => {
  await shell(page, {
    rail: true,
    scheme: 'dark',
    state: { phase: 'idle', current: '0.5.3', channel: 'release', last_result: { ok: false, skip: true, from: '0.5.3', to: '0.5.4', reason: 'Otto 0.5.4 did not answer within 120 s.', log: '/tmp/otto-updates/finish-1.log' } },
  });
  await page.goto('/#/agents');
  const railRow = page.locator('[data-testid="update-row"][aria-label="Update failed and was undone"]');
  await expect(railRow).toBeVisible({ timeout: 30_000 });
  await expect(railRow).toHaveAttribute('title', 'Update failed and was undone');
  await shot(page, 'rail-failed-dark');
  await railRow.click();
  const dialog = page.getByRole('dialog', { name: 'Update failed and was undone' });
  await expect(dialog).toContainText('did not answer within 120 s');
  await dialog.getByRole('button', { name: 'Show the update log' }).click();
  await expect.poll(async () => (await fx(page).calls('plugin:opener|reveal_item_in_dir')).map((c) => c.args.paths)).toEqual([['/tmp/otto-updates/finish-1.log']]);
  await shot(page, 'failed-dialog-dark');
  await page.getByTestId('update-primary').click();
  await expect(page.getByTestId('update-row')).toHaveCount(0);
  await expect.poll(async () => (await fx(page).calls('update_result_seen')).length).toBe(1);
  await fx(page).emit({ phase: 'idle', current: '0.5.4', channel: 'release', last_result: { ok: true, from: '0.5.3', to: '0.5.4' } });
  await expect(page.getByText('Updated to 0.5.4')).toBeVisible();
});

test('a copy outside /Applications says why it cannot install, with nothing to press', async ({ page }) => {
  await shell(page, { state: { ...AVAILABLE, blocked: 'Move Otto to the Applications folder to get updates (it runs from /Users/me/Downloads/Otto.app).' }, scheme: 'light' });
  await page.goto('/#/agents');
  await page.locator('.navigator [data-testid="update-row"]').click({ timeout: 30_000 });
  await expect(page.getByTestId('update-dialog')).toContainText('Move Otto to the Applications folder');
  await expect(page.getByTestId('update-primary')).toHaveText('Close');
  await shot(page, 'blocked-light');
});

test('outside the desktop app there is no update UI at all', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);
  await page.goto('/#/settings/updates');
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('updates-settings')).toHaveCount(0);
  await expect(page.getByTestId('update-row')).toHaveCount(0);
});

test('the restart step reads the daemon’s real count (restart-impact, not routed)', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  await seedShellSession(ctx, base, await seedWorkspace(ctx, base, 'Restart impact'));
  await ctx.dispose();
  await shell(page, { state: { ...AVAILABLE, phase: 'staged' }, scheme: 'light' });
  const real = page.waitForResponse((r) => r.url().endsWith('/api/v1/system/restart-impact'));
  await page.goto('/#/agents');
  await expect(page.locator('.navigator [data-testid="update-restart"]')).toBeVisible({ timeout: 30_000 });
  await expect.poll(async () => (await fx(page).calls('plugin:event|listen')).some((c) => c.args.event === 'otto://menu')).toBe(true);
  await fx(page).menu('check-updates');
  const impact = (await (await real).json()) as { keeps: { count: number; label: string }[]; ends: { count: number; label: string }[] };
  const sessions = impact.keeps.find((k) => /session/.test(k.label));
  expect(sessions?.count, JSON.stringify(impact)).toBeGreaterThanOrEqual(1);
  await expect(page.getByTestId('restart-impact')).toContainText(`${sessions!.count} ${sessions!.label}`);
  const ends = impact.ends.reduce((n, l) => n + l.count, 0);
  await expect(page.getByTestId('update-primary')).toHaveText(ends ? `Restart and end ${ends}` : 'Restart now');
  await shot(page, 'staged-real-impact-light');
});

// Background updates: the shell checks every 30 min and, with "Install updates
// automatically", downloads on its own; here its events are faked.
for (const scheme of ['light', 'dark'] as const) {
  test(`background download → Restart by the account chip and in the Otto menu, one confirm naming what keeps running (${scheme})`, async ({ page }) => {
    const IDLE = { phase: 'idle', current: '0.5.3', channel: 'release', auto_install: true, last_check: 1_795_600_000 };
    await shell(page, { state: IDLE, scheme });
    await page.route('**/api/v1/system/restart-impact', (r) => r.fulfill({ json: { keeps: [{ kind: 'sessions', label: 'agent and shell sessions', count: 4 }], ends: [] } }));
    await page.goto('/#/agents');
    await expect(page.locator('.navigator')).toBeVisible({ timeout: 30_000 });
    await expect.poll(async () => (await fx(page).calls('plugin:event|listen')).some((c) => c.args.event === 'otto://menu')).toBe(true);
    const row = page.locator('.navigator [data-testid="update-row"]');
    const restart = page.locator('.navigator [data-testid="update-restart"]');

    // A background check shows nothing; its download shows quietly.
    await fx(page).emit({ ...IDLE, phase: 'checking' });
    await expect(row).toHaveCount(0);
    await expect(page.getByTestId('update-dialog')).toHaveCount(0);
    await fx(page).emit({ ...AVAILABLE, auto_install: true, phase: 'downloading', received: 55_020_000 });
    await expect(row).toHaveText(/Downloading… 42 %/);
    await expect(restart).toHaveCount(0);
    // The dialog shows the same download instead of starting a second one.
    await fx(page).menu('check-updates');
    await expect(page.getByTestId('update-primary')).toHaveText('Downloading… 42 %');
    await expect(page.getByTestId('update-primary')).toBeDisabled();
    await page.getByRole('button', { name: 'Later' }).click();
    expect(await fx(page).calls('update_download')).toHaveLength(0);

    // Ready: one small button in the footer row, beside the account chip.
    await fx(page).emit({ ...AVAILABLE, auto_install: true, phase: 'staged' });
    await expect(restart).toHaveAccessibleName('Restart to update to 0.5.4');
    await expect(restart).toHaveAttribute('title', 'Restart to update to 0.5.4');
    // Compact at the default 240 px: glyph + "Update", never cut; the
    // account chip keeps its avatar and the start of its name beside it.
    await expect(restart).toHaveText('Update');
    expect(await restart.evaluate((el) => el.scrollWidth <= el.clientWidth)).toBe(true);
    await expect(page.getByTestId('nav-account').locator('.me-n')).toBeVisible();
    await expect(row).toHaveCount(0);
    const [chip, btn, help] = await Promise.all([page.getByTestId('nav-account').boundingBox(), restart.boundingBox(), page.locator('.nav-foot button[title="Help"]').boundingBox()]);
    expect(Math.abs(chip!.y + chip!.height / 2 - (btn!.y + btn!.height / 2))).toBeLessThan(3);
    expect(btn!.x).toBeGreaterThan(chip!.x);
    expect(btn!.x + btn!.width).toBeLessThanOrEqual(help!.x);
    await shot(page, `footer-ready-${scheme}`);
    await page.locator('.navigator').screenshot({ path: test.info().outputPath(`update-navigator-ready-${scheme}.png`), animations: 'disabled' });

    // Sessions run: one confirm says they keep running. Cancel restarts nothing.
    await restart.click();
    const confirm = page.getByRole('dialog', { name: 'Restart to update to 0.5.4?' });
    await expect(confirm).toContainText('4 agent and shell sessions keep running; Otto restarts and picks up where it was.');
    await shot(page, `footer-confirm-${scheme}`);
    await confirm.getByRole('button', { name: 'Cancel' }).click();
    expect(await fx(page).calls('update_restart')).toHaveLength(0);

    // Otto ▸ Restart to Update to 0.5.4: the same confirm, then install + relaunch.
    await fx(page).menu('restart-update');
    await page.getByRole('dialog', { name: 'Restart to update to 0.5.4?' }).getByRole('button', { name: 'Restart now' }).click();
    await expect.poll(async () => (await fx(page).calls('update_restart')).length).toBe(1);
    await expect(restart).toHaveAccessibleName('Restarting…');
    await expect(restart).toBeDisabled();
  });
}

test('the collapsed Navigator shows the same Restart as one accent icon', async ({ page }) => {
  await shell(page, { state: { ...AVAILABLE, auto_install: true, phase: 'staged' }, rail: true, scheme: 'dark' });
  await page.route('**/api/v1/system/restart-impact', (r) => r.fulfill({ json: { keeps: [{ kind: 'sessions', label: 'agent and shell sessions', count: 2 }], ends: [] } }));
  await page.goto('/#/agents');
  const rail = page.locator('.rail [data-testid="update-restart"][aria-label="Restart to update to 0.5.4"]');
  await expect(rail).toBeVisible({ timeout: 30_000 });
  await expect(page.getByTestId('update-row')).toHaveCount(0);
  await shot(page, 'rail-ready-dark');
  await rail.click();
  await expect(page.getByRole('dialog', { name: 'Restart to update to 0.5.4?' })).toContainText('2 agent and shell sessions keep running');
});
