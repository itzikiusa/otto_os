import { test, expect, type APIRequestContext } from '@playwright/test';
import { existsSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx, seedWorkspace } from './seed';

// Desktop BROWSER: ⌘I close commands + ⌘T New-Session keyboard navigation.
// Uses explicit session titles (theme-agnostic) so it never races the mobile
// session-names spec on the shared per-user active theme. Real keyboard + no
// drawer make the palette/dialog flows reliable at desktop width.
//
// Only meaningful on the desktop-browser project; self-skips on mobile/tablet.

let ctx: APIRequestContext;
let base: string;
let wsId = '';
const SHELLS = ['Zlatan', 'Pirlo', 'Buffon'];
const idByTitle: Record<string, string> = {};

async function freshWorkspaceWithShells(): Promise<void> {
  wsId = await seedWorkspace(ctx, base);
  for (const title of SHELLS) {
    const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
      data: { kind: 'agent', provider: 'shell', title, cwd: '/tmp', meta: { origin: 'e2e' } },
    });
    if (!r.ok()) throw new Error(`seed ${title} → ${r.status()} ${await r.text()}`);
    idByTitle[title] = (await r.json()).id as string;
  }
}

async function isArchived(id: string): Promise<boolean> {
  const r = await ctx.get(`${base}/api/v1/sessions/${id}`);
  if (!r.ok()) return true; // gone (killed) counts as closed
  return ((await r.json()) as { archived?: boolean }).archived === true;
}

async function sessionExists(id: string): Promise<boolean> {
  return (await ctx.get(`${base}/api/v1/sessions/${id}`)).ok();
}

/** Open the ⌘I plain-English palette and submit `text`. `confirm` names the
 *  dialog a guarded close raises (several sessions, a delete, an agent
 *  mid-turn) and the button that accepts it. */
async function runOttoCommand(
  page: import('@playwright/test').Page,
  text: string,
  confirm?: { title: string; button: string },
): Promise<void> {
  await page.keyboard.press('Meta+i');
  const box = page.locator('.pal-english textarea');
  await expect(box).toBeVisible({ timeout: 10_000 });
  await box.fill(text);
  await page.keyboard.press('Meta+Enter');
  if (confirm) {
    const dialog = page.getByRole('dialog', { name: confirm.title });
    await expect(dialog).toBeVisible({ timeout: 10_000 });
    await dialog.getByRole('button', { name: confirm.button, exact: true }).click();
  }
  // The palette closes itself on a handled command.
  await expect(box).toBeHidden({ timeout: 10_000 });
}

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const c = await apiCtx();
  ctx = c.ctx;
  base = c.base;
  await freshWorkspaceWithShells();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    localStorage.setItem('otto_agents_fold_nav', '1'); // the real Agents width: navigator on its rail
  }, wsId);
  await page.goto('/#/agents');
  // Wait until the seeded sessions are loaded into the store (names visible).
  await expect(page.getByText('Zlatan').first()).toBeVisible({ timeout: 20_000 });
});

test.afterEach(async () => {
  await ctx?.dispose();
});

test('⌘I: close a session by NAME, then close ALL of a provider', async ({ page }) => {
  // A workspace-less ("No workspace") shell: the store holds it for the
  // sidebar group in every workspace, but it is not this workspace's session.
  const scratchTitle = `Scratch bystander ${Date.now().toString(36)}`;
  const sr = await ctx.post(`${base}/api/v1/workspaces/scratch/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: scratchTitle, cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  expect(sr.ok(), await sr.text()).toBeTruthy();
  const scratchId = (await sr.json()).id as string;
  try {
    await expect(page.locator('[data-testid^="agents-row-"] .tr-main', { hasText: scratchTitle })).toBeVisible({ timeout: 20_000 });

    // "close zlatan" → only that session is archived, without a dialog: one
    // plain shell (its prompt output reads as "working", but a shell is never an
    // agent mid-turn).
    await runOttoCommand(page, 'please close zlatan');
    await expect.poll(() => isArchived(idByTitle.Zlatan), { timeout: 15_000 }).toBe(true);
    // The others are untouched.
    expect(await isArchived(idByTitle.Pirlo)).toBe(false);
    expect(await isArchived(idByTitle.Buffon)).toBe(false);

    // "close all shell sessions" → every remaining shell is archived, after ONE
    // confirm naming the count (a close that ends several sessions always asks,
    // like the tab bar's multi-close).
    await runOttoCommand(page, 'please close all shell sessions', {
      title: 'Archive 2 sessions?',
      button: 'Archive 2 sessions',
    });
    await expect.poll(() => isArchived(idByTitle.Pirlo), { timeout: 15_000 }).toBe(true);
    await expect.poll(() => isArchived(idByTitle.Buffon), { timeout: 15_000 }).toBe(true);
    // …but only THIS workspace's: the scratch shell is left running.
    expect(await isArchived(scratchId)).toBe(false);
  } finally {
    // Every workspace lists it: a leftover would change the next spec's counts.
    await ctx.delete(`${base}/api/v1/sessions/${scratchId}`);
  }
});

test('⌘I: "delete <name>" asks first, then removes the session permanently (not just archive)', async ({ page }) => {
  await page.keyboard.press('Meta+i');
  const box = page.locator('.pal-english textarea');
  await expect(box).toBeVisible({ timeout: 10_000 });
  await box.fill('please delete pirlo');
  await page.keyboard.press('Meta+Enter');
  // A permanent delete confirms first (the floating bar's guard, now in ⌘I
  // too) and names what goes; nothing is deleted until it's confirmed.
  const dialog = page.getByRole('dialog', { name: 'Delete session?' });
  await expect(dialog).toBeVisible({ timeout: 10_000 });
  await expect(dialog).toContainText('Pirlo');
  expect(await sessionExists(idByTitle.Pirlo)).toBe(true);
  await dialog.getByRole('button', { name: 'Delete', exact: true }).click();
  await expect(box).toBeHidden({ timeout: 10_000 });
  // Gone entirely — a GET returns 404, unlike archive which keeps the row.
  await expect.poll(() => sessionExists(idByTitle.Pirlo), { timeout: 15_000 }).toBe(false);
  // The others are untouched.
  expect(await sessionExists(idByTitle.Zlatan)).toBe(true);
  expect(await sessionExists(idByTitle.Buffon)).toBe(true);
});

test('⌘I: "send to <name/session N> <msg>" delivers to the right session', async ({ page }) => {
  // Open Zlatan as pane #1 so a positional address ("session 1") resolves.
  await page.goto(`/#/agents/${idByTitle.Zlatan}`);
  await expect(page.locator('.term-host')).toBeVisible({ timeout: 30_000 });

  const posFile = join(tmpdir(), `otto-e2e-pos-${Date.now()}`);
  const nameFile = join(tmpdir(), `otto-e2e-name-${Date.now()}`);

  // "send to session 1 <cmd>" → the shell in pane 1 runs it (this is the exact
  // form the user reported as broken — it must NOT fall through to the AI).
  await runOttoCommand(page, `send to session 1 touch ${posFile}`);
  await expect.poll(() => existsSync(posFile), { timeout: 15_000 }).toBe(true);

  // "send to zlatan <cmd>" → addressed by name.
  await runOttoCommand(page, `send to zlatan touch ${nameFile}`);
  await expect.poll(() => existsSync(nameFile), { timeout: 15_000 }).toBe(true);
});

test('⌘I: "open shell session" spawns even when a title contains "open" (regression)', async ({
  page,
}) => {
  // A session whose TITLE contains the word "open" used to hijack the command
  // via bare-name addressing: "open" matched the title word, so "shell session"
  // was sent as a message ("Sent to 0 sessions") instead of spawning. The
  // deterministic parser must win over bare (unverbed) addressing.
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Open Zone', cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  expect(r.ok()).toBe(true);
  // Wait for the store to see it, so the palette's matcher has the bait title.
  await expect(page.getByText('Open Zone').first()).toBeVisible({ timeout: 20_000 });

  const countSessions = async (): Promise<number> => {
    const list = (await (await ctx.get(`${base}/api/v1/workspaces/${wsId}/sessions`)).json()) as {
      archived: boolean;
    }[];
    return list.filter((s) => !s.archived).length;
  };
  const before = await countSessions();
  await runOttoCommand(page, 'open shell session');
  await expect.poll(countSessions, { timeout: 15_000 }).toBe(before + 1);
});

test('⌘T: arrow keys switch provider, Tab moves to the next field', async ({ page }) => {
  await page.keyboard.press('Meta+t');
  // The sheet has two radiogroups (Workspace, Provider); drive the provider one.
  const group = page.getByRole('radiogroup', { name: /^Provider/ });
  await expect(group).toBeVisible({ timeout: 10_000 });

  // Focus the currently-selected provider radio.
  const checked = group.locator('[role="radio"][aria-checked="true"]');
  await checked.focus();
  const before = await checked.getAttribute('aria-label').catch(() => null);
  const beforeText = (await checked.textContent())?.trim();

  // ArrowRight moves the selection to a different provider.
  await page.keyboard.press('ArrowRight');
  const checkedAfter = group.locator('[role="radio"][aria-checked="true"]');
  await expect(checkedAfter).toHaveCount(1);
  const afterText = (await checkedAfter.textContent())?.trim();
  expect(afterText).not.toBe(beforeText);
  void before;

  // Tab leaves the radio set (roving tabindex: no other provider radio is a
  // Tab stop) and walks forward to the Title field (behind Options, A4).
  await page.getByTestId('ns-options').click();
  await checked.focus();
  // The selected card's batch −/+ buttons, the first message and the
  // workspace / account / model / network pickers sit in between, so walk
  // the Tab order instead of assuming Title is the very next stop.
  let reachedTitle = false;
  for (let i = 0; i < 20 && !reachedTitle; i++) {
    await page.keyboard.press('Tab');
    const stop = await page.evaluate(() => {
      const el = document.activeElement as HTMLElement | null;
      return { id: el?.id ?? '', provider: el?.getAttribute('role') === 'radio' && el.closest('[role="radiogroup"]')?.getAttribute('aria-labelledby') === 'ns-provider-label' };
    });
    expect(stop.provider, 'Tab must not land on another provider radio').toBe(false);
    reachedTitle = stop.id === 'ns-title';
  }
  await expect(page.locator('#ns-title')).toBeFocused();

  await page.keyboard.press('Escape');
});

test('⌘⇧R hard-reloads the UI and keeps sessions; plain ⌘R does not', async ({ page }) => {
  await expect(page.getByText('Zlatan').first()).toBeVisible({ timeout: 20_000 });

  // Plain ⌘R is left alone — stamp a sentinel on this window and confirm it
  // survives a ⌘R (no reload).
  await page.evaluate(() => ((window as unknown as { __otto?: number }).__otto = 1));
  await page.keyboard.press('Meta+r');
  await page.waitForTimeout(800);
  expect(await page.evaluate(() => (window as unknown as { __otto?: number }).__otto)).toBe(1);

  // ⌘⇧R reloads the page — the sentinel is destroyed with the old window.
  await page.keyboard.press('Meta+Shift+r');
  await page.waitForFunction(
    () => (window as unknown as { __otto?: number }).__otto === undefined,
    null,
    { timeout: 15_000 },
  );

  // Sessions live in the daemon, so they're still listed after the reload.
  await expect(page.getByText('Zlatan').first()).toBeVisible({ timeout: 20_000 });
});

test('shell reconnect: an exited shell offers Reconnect and comes back live', async ({ page }) => {
  const id = idByTitle.Buffon;
  await page.goto(`/#/agents/${id}`);
  await expect(page.locator('.term-host')).toBeVisible({ timeout: 30_000 });

  // Make the shell exit, then wait for the exited overlay.
  await ctx.post(`${base}/api/v1/sessions/${id}/input`, { data: { text: 'exit', submit: true } });
  const overlay = page.locator('.term-overlay');
  await expect(overlay).toBeVisible({ timeout: 20_000 });

  // A plain shell isn't WS-resumable, so the overlay offers "Restart session"
  // (a respawn — it used to be mislabelled "Reconnect") rather than "Resume".
  // Clicking it brings the session back live.
  const reconnect = overlay.getByRole('button', { name: /^(Restart session|Reconnect)$/ });
  await expect(reconnect).toBeVisible({ timeout: 10_000 });
  await reconnect.click();

  await expect
    .poll(
      async () => {
        const r = await ctx.get(`${base}/api/v1/sessions/${id}`);
        return r.ok() ? ((await r.json()) as { status?: string }).status : 'gone';
      },
      { timeout: 20_000 },
    )
    .toMatch(/running|working|idle/);
  // Overlay clears once reconnected.
  await expect(overlay).toBeHidden({ timeout: 10_000 });
});

test('shell terminal fits its pane (no stale-narrow PTY width)', async ({ page }) => {
  await page.goto(`/#/agents/${idByTitle.Zlatan}`);
  const host = page.locator('.term-host');
  await expect(host).toBeVisible({ timeout: 30_000 });
  // After the connect-time fit, the grid must reflect the wide desktop pane —
  // the wrapping bug pinned shells to ~46 cols regardless of width.
  await expect
    .poll(() => host.getAttribute('data-cols').then((v: string | null) => Number(v ?? '0')), {
      timeout: 15_000,
    })
    .toBeGreaterThan(100);
});

test('expanding the right panel to wide view leaves the terminal grid untouched', async ({ page }) => {
  await page.goto(`/#/agents/${idByTitle.Zlatan}`);
  const host = page.locator('.term-host');
  const cols = () => host.getAttribute('data-cols').then((v: string | null) => Number(v ?? '0'));
  await expect(host).toBeVisible({ timeout: 30_000 });
  await expect.poll(cols, { timeout: 15_000 }).toBeGreaterThan(100);

  // Open the right panel (⌘J) and let the pane re-fit to the reduced width.
  await page.keyboard.press('Meta+j');
  const more = page.getByTestId('rpanel-more');
  await expect(more).toBeVisible({ timeout: 10_000 });
  await page.waitForTimeout(1000); // fit debounce + verify timers (200/650ms)
  const before = await cols();
  expect(before).toBeGreaterThan(50);

  // Expand to viewport-max: the session pane is squeezed to a sliver. The
  // terminal must NOT push that sliver grid to the PTY (a TUI would repaint at
  // ~12 cols and permanently mangle its scrollback) — the grid stays put.
  await more.click();
  await page.getByRole('menuitem', { name: 'Expand panel', exact: true }).click();
  await page.waitForTimeout(1200);
  expect(await cols()).toBe(before);

  // Restoring the panel re-fits back to the same measurement, no repaint churn.
  await more.click();
  await page.getByRole('menuitem', { name: 'Restore panel width', exact: true }).click();
  await expect.poll(cols, { timeout: 10_000 }).toBe(before);
});
