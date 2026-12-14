import { test, expect, type Locator, type Page, type TestInfo } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// Fresh-profile, narrow-width, keyboard-only verification of the first session
// creation dialog through visible buttons: open -> navigate -> go back -> return,
// always stopping BEFORE creating any real session.

test.use({ serviceWorkers: 'block' });

const SHOT_DIR = process.env.OTTO_F7_SHOT_DIR;
const TRACE_DIR = process.env.OTTO_F7_TRACE_DIR;

interface FocusStop {
  step: number;
  phase: string;
  key: string;
  tag: string;
  role: string | null;
  id: string;
  testId: string | null;
  name: string;
  focusVisible: boolean;
  inDialog: boolean;
  inViewport: boolean;
}

function nextTabKey(browserName: string): string {
  // macOS WebKit requires Option+Tab to visit buttons and non-text controls.
  return browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab';
}

function prevTabKey(browserName: string): string {
  return browserName === 'webkit' && process.platform === 'darwin' ? 'Shift+Alt+Tab' : 'Shift+Tab';
}

async function activeSummary(page: Page): Promise<Omit<FocusStop, 'step' | 'phase' | 'key'>> {
  return page.evaluate(() => {
    const el = document.activeElement as HTMLElement | null;
    if (!el) {
      return {
        tag: 'NONE',
        role: null,
        id: '',
        testId: null,
        name: '',
        focusVisible: false,
        inDialog: false,
        inViewport: false,
      };
    }
    const r = el.getBoundingClientRect();
    const label =
      el.getAttribute('aria-label') ||
      el.getAttribute('title') ||
      (el.textContent ?? '').replace(/\s+/g, ' ').trim().slice(0, 80);
    return {
      tag: el.tagName,
      role: el.getAttribute('role'),
      id: el.id || '',
      testId: el.getAttribute('data-testid'),
      name: label,
      focusVisible: el.matches(':focus-visible'),
      inDialog: Boolean(el.closest('[role="dialog"]')),
      inViewport:
        r.width > 0 &&
        r.height > 0 &&
        r.left >= -1 &&
        r.top >= -1 &&
        r.right <= window.innerWidth + 1 &&
        r.bottom <= window.innerHeight + 1,
    };
  });
}

async function tabToLocator(
  page: Page,
  target: Locator,
  key: string,
  phase: string,
  trace: FocusStop[],
  maxSteps = 120,
): Promise<number> {
  await expect(target).toBeVisible();
  const seen = new Map<string, number>();
  for (let i = 0; i < maxSteps; i++) {
    const reached = await target.evaluate((el) => el === document.activeElement);
    const snap = await activeSummary(page);
    if (reached) {
      trace.push({ step: trace.length + 1, phase, key: i === 0 ? 'initial' : key, ...snap });
      return i;
    }
    const sig = await page.evaluate(() => {
      const a = document.activeElement;
      if (!a) return 'NONE';
      return `${a.tagName}#${a.id}@${Array.from(document.querySelectorAll('*')).indexOf(a)}`;
    });
    const visits = (seen.get(sig) ?? 0) + 1;
    if (visits > 2) {
      throw new Error(
        `Tab cycle in phase "${phase}" without reaching target (last focus: ${snap.tag} "${snap.name}" role=${snap.role})`,
      );
    }
    seen.set(sig, visits);
    if (i > 0) trace.push({ step: trace.length + 1, phase, key, ...snap });
    await page.keyboard.press(key);
  }
  const snap = await activeSummary(page);
  throw new Error(
    `Exceeded ${maxSteps} presses of ${key} in phase "${phase}" without reaching target (last focus: ${snap.tag} "${snap.name}")`,
  );
}

async function saveShot(page: Page, info: TestInfo, slug: string): Promise<void> {
  const filename = `${info.project.name}-${slug}.png`;
  if (SHOT_DIR) {
    mkdirSync(SHOT_DIR, { recursive: true });
    await page.screenshot({ path: join(SHOT_DIR, filename), animations: 'disabled' });
  } else {
    await page.screenshot({ path: info.outputPath(filename), animations: 'disabled' });
  }
}

function saveTrace(info: TestInfo, slug: string, payload: unknown): void {
  if (!TRACE_DIR) return;
  mkdirSync(TRACE_DIR, { recursive: true });
  writeFileSync(join(TRACE_DIR, `${info.project.name}-${slug}.json`), JSON.stringify(payload, null, 2));
}

async function scanDialogA11y(page: Page, label: string) {
  const { violations } = await new AxeBuilder({ page })
    .include('.sheet[role="dialog"]')
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa'])
    .analyze();
  const blocking = violations.filter((v) => v.impact === 'critical' || v.impact === 'serious');
  expect(
    blocking.map((v) => ({ id: v.id, impact: v.impact, targets: v.nodes.map((n) => n.target) })),
    `critical/serious axe violations in ${label}`,
  ).toEqual([]);
  return violations.map((v) => ({ id: v.id, impact: v.impact, count: v.nodes.length }));
}

async function setupFreshProfile(
  page: Page,
  viewport: { width: number; height: number },
  colorScheme: 'light' | 'dark',
): Promise<{ sessionCreates: string[]; externalRequests: string[]; pageErrors: string[] }> {
  const sessionCreates: string[] = [];
  const externalRequests: string[] = [];
  const pageErrors: string[] = [];

  page.on('pageerror', (err) => pageErrors.push(err.message));
  page.on('request', (req) => {
    const url = req.url();
    if (url.startsWith('http://') || url.startsWith('https://')) {
      const host = new URL(url).hostname;
      if (host !== '127.0.0.1' && host !== 'localhost') {
        externalRequests.push(`${req.method()} ${url}`);
      }
    }
    if (
      req.method() === 'POST' &&
      /\/api\/v1\/(?:workspaces\/[^/]+\/)?(?:runtime-)?sessions(?:\/|\?|$)/.test(url)
    ) {
      sessionCreates.push(`${req.method()} ${new URL(url).pathname}`);
    }
  });

  await page.setViewportSize(viewport);
  await page.emulateMedia({ colorScheme });

  // Fresh profile: keep only daemon auth/base from storageState and clear all
  // first-run / workspace / launch preferences so the user starts cold.
  await page.addInitScript(() => {
    const keep = new Set(['otto_token', 'otto_base', 'otto.term.renderer', 'otto_sidebar_used']);
    for (const key of Object.keys(localStorage)) {
      if (!keep.has(key)) localStorage.removeItem(key);
    }
  });

  // Deterministic fresh profile: zero workspaces, zero sessions, zero threads.
  await page.route('**/api/v1/workspaces', (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: [] });
    return route.fulfill({ status: 405, json: { code: 'blocked', message: 'read-only fresh-profile test' } });
  });
  await page.route('**/api/v1/runtime-sessions', (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: [] });
    sessionCreates.push(`${route.request().method()} ${new URL(route.request().url()).pathname}`);
    return route.fulfill({ status: 500, json: { code: 'blocked', message: 'must not create runtime session' } });
  });
  await page.route('**/api/v1/workspaces/*/runtime-sessions', (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: [] });
    sessionCreates.push(`${route.request().method()} ${new URL(route.request().url()).pathname}`);
    return route.fulfill({ status: 500, json: { code: 'blocked', message: 'must not create runtime session' } });
  });
  await page.route('**/api/v1/workspaces/*/sessions*', (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: [] });
    sessionCreates.push(`${route.request().method()} ${new URL(route.request().url()).pathname}`);
    return route.fulfill({ status: 500, json: { code: 'blocked', message: 'must not create session' } });
  });
  await page.route('**/api/v1/sessions*', (route) => {
    if (route.request().method() === 'GET') return route.fulfill({ json: [] });
    sessionCreates.push(`${route.request().method()} ${new URL(route.request().url()).pathname}`);
    return route.fulfill({ status: 500, json: { code: 'blocked', message: 'must not create session' } });
  });
  await page.route('**/api/v1/library/bundled', (route) =>
    route.fulfill({
      json: ['grill', 'correctness-review'].map((name) => ({
        name,
        category: 'Review',
        version: 1,
        description: 'Synthetic skill',
        installed_version: null,
        state: 'not_installed',
        update_available: false,
      })),
    }),
  );

  return { sessionCreates, externalRequests, pageErrors };
}

async function assertDialogLayout(page: Page, dialog: Locator): Promise<void> {
  await expect(dialog).toBeVisible({ timeout: 10_000 });
  await expectFullyInViewport(page, dialog, 'New session dialog');
  await expectFullyInViewport(page, dialog.locator('footer'), 'New session footer');
  await expectNoHorizontalOverflow(page);
  const dialogOverflow = await dialog.evaluate((el) => el.scrollWidth - el.clientWidth);
  expect(dialogOverflow, 'New session dialog internal horizontal overflow (px)').toBeLessThanOrEqual(2);
}

test('fresh profile at 390x844 (light): keyboard-only visible buttons open New session, trap Tab, Cancel back, return, and stop before submit', async ({
  page,
  browserName,
}, info) => {
  const { sessionCreates, externalRequests, pageErrors } = await setupFreshProfile(
    page,
    { width: 390, height: 844 },
    'light',
  );
  const tab = nextTabKey(browserName);
  const shiftTab = prevTabKey(browserName);
  const trace: FocusStop[] = [];

  await page.goto('/#/agents');
  await expect(page.locator('html')).toHaveAttribute('data-scheme', 'light');

  // Fresh profile lands on FirstRunCoach; at <= 640px TabBar is hidden so the
  // visible path on Agents to New session is Dismiss -> EmptyState "New session…".
  const coach = page.locator('.coach');
  await expect(coach).toBeVisible({ timeout: 20_000 });
  await expectNoHorizontalOverflow(page);
  await saveShot(page, info, '390-fresh-coach');

  const dismiss = coach.getByRole('button', { name: 'Dismiss the getting-started guide' });
  await expect(dismiss).toBeVisible();
  await expectFullyInViewport(page, dismiss, 'Dismiss coach button');

  await tabToLocator(page, dismiss, tab, 'reach-dismiss-coach', trace);
  await expect(dismiss).toBeFocused();
  await page.keyboard.press('Enter');

  // Dismissing the coach focuses agentsBody and reveals EmptyState with "New session…".
  const newSessionBtn = page.getByTestId('page-empty').getByRole('button', { name: 'New session…' });
  await expect(newSessionBtn).toBeVisible({ timeout: 10_000 });
  await expectFullyInViewport(page, newSessionBtn, 'EmptyState New session button');
  await expectNoHorizontalOverflow(page);
  await saveShot(page, info, '390-empty-state');

  await tabToLocator(page, newSessionBtn, tab, 'reach-new-session-btn', trace);
  await expect(newSessionBtn).toBeFocused();
  await page.keyboard.press('Enter');

  // First visit inside New session dialog.
  const dialog = page.getByRole('dialog', { name: 'New session' });
  await assertDialogLayout(page, dialog);
  const axeViolations = await scanDialogA11y(page, '390x844 light New session');

  const selectedCard = dialog.locator('.provider-card.selected .card-main');
  await expect(selectedCard).toBeFocused({ timeout: 10_000 });
  const initialProvider = (await dialog.locator('.provider-card.selected .provider-name').innerText()).trim();
  trace.push({ step: trace.length + 1, phase: 'dialog-open-1', key: 'autofocus', ...(await activeSummary(page)) });
  await saveShot(page, info, '390-dialog-open-1');

  // Arrow keys change the selected provider without creating a session.
  await page.keyboard.press('ArrowRight');
  await expect(dialog.locator('.provider-card.selected .card-main')).toBeFocused();
  const nextProvider = (await dialog.locator('.provider-card.selected .provider-name').innerText()).trim();
  expect(nextProvider).not.toBe(initialProvider);
  await page.keyboard.press('ArrowLeft');
  await expect(dialog.locator('.provider-card.selected .provider-name')).toHaveText(initialProvider);

  // Keyboard-traverse to Options and toggle it open, then check narrow layout.
  const optionsBtn = dialog.getByTestId('ns-options');
  await tabToLocator(page, optionsBtn, tab, 'dialog-1-to-options', trace);
  await expect(optionsBtn).toBeFocused();
  await page.keyboard.press('Space');
  await expect(optionsBtn).toHaveAttribute('aria-expanded', 'true');
  await expect(dialog.locator('#ns-title')).toBeVisible();
  await expect(dialog.locator('#ns-cwd')).toBeVisible();
  await assertDialogLayout(page, dialog);

  // Traverse to Cancel and confirm Start session is visible and enabled nearby,
  // plus verify Tab wraps cleanly inside the modal (focus trap) without leaving it.
  const cancelBtn = dialog.getByRole('button', { name: 'Cancel', exact: true });
  const startBtn = dialog.getByRole('button', { name: /^Start (session|thread|\d+ sessions)$/ });
  const closeBtn = dialog.getByRole('button', { name: 'Close', exact: true });
  await expect(startBtn).toBeVisible();
  await expect(startBtn).toBeEnabled();
  await tabToLocator(page, cancelBtn, tab, 'dialog-1-to-cancel', trace);
  await expect(cancelBtn).toBeFocused();

  // Record any inline warning/error banners rendered inside Options on a fresh profile.
  const optionsWarnings = (await dialog.locator('[role="alert"], .load-state, .network-picker [role="status"]').allInnerTexts())
    .map((t) => t.replace(/\s+/g, ' ').trim())
    .filter(Boolean);

  await page.keyboard.press(tab);
  await expect(startBtn).toBeFocused();
  trace.push({ step: trace.length + 1, phase: 'dialog-1-verify-start-reachable', key: tab, ...(await activeSummary(page)) });
  await page.keyboard.press(tab);
  await expect(closeBtn).toBeFocused();
  trace.push({ step: trace.length + 1, phase: 'dialog-1-wrap-trap', key: tab, ...(await activeSummary(page)) });
  await page.keyboard.press(shiftTab);
  await expect(startBtn).toBeFocused();
  await page.keyboard.press(shiftTab);
  await expect(cancelBtn).toBeFocused();

  // Go BACK via visible Cancel button (keyboard Enter).
  await page.keyboard.press('Enter');
  await expect(dialog).toHaveCount(0, { timeout: 10_000 });
  await expect(newSessionBtn).toBeFocused({ timeout: 10_000 });
  trace.push({ step: trace.length + 1, phase: 'after-cancel-back', key: 'Enter', ...(await activeSummary(page)) });
  await saveShot(page, info, '390-after-cancel-back');

  // RETURN into New session dialog via keyboard Space on the focused trigger button.
  await page.keyboard.press('Space');
  await assertDialogLayout(page, dialog);
  await expect(dialog.locator('.provider-card.selected .card-main')).toBeFocused({ timeout: 10_000 });
  trace.push({ step: trace.length + 1, phase: 'dialog-return-2', key: 'Space', ...(await activeSummary(page)) });
  await saveShot(page, info, '390-dialog-return-2');

  // Verify Start session is reachable again on return, then STOP BEFORE submitting.
  await tabToLocator(page, startBtn, tab, 'dialog-2-to-start-stop-before-submit', trace);
  await expect(startBtn).toBeFocused();
  await expect(startBtn).toBeVisible();
  await expectFullyInViewport(page, startBtn, 'Start session button on return');

  // Close cleanly via Escape to leave no open overlay and verify focus return again.
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0, { timeout: 10_000 });
  await expect(newSessionBtn).toBeFocused({ timeout: 10_000 });

  saveTrace(info, '390-light', {
    viewport: '390x844',
    colorScheme: 'light',
    axeViolations,
    optionsWarnings,
    sessionCreates,
    externalRequests,
    pageErrors,
    trace,
  });

  expect(await page.locator('.toast.error').allTextContents()).toEqual([]);
  expect(sessionCreates, 'must stop before creating any real session').toEqual([]);
  expect(externalRequests, 'must not make any external requests').toEqual([]);
  expect(pageErrors, 'must not emit uncaught page errors').toEqual([]);
});

test('fresh profile at 640x800 (dark): keyboard-only open, dirty-draft Keep editing & Discard back, return, and stop before submit', async ({
  page,
  browserName,
}, info) => {
  const { sessionCreates, externalRequests, pageErrors } = await setupFreshProfile(
    page,
    { width: 640, height: 800 },
    'dark',
  );
  const tab = nextTabKey(browserName);
  const trace: FocusStop[] = [];

  await page.goto('/#/agents');
  await expect(page.locator('html')).toHaveAttribute('data-scheme', 'dark');

  const coach = page.locator('.coach');
  await expect(coach).toBeVisible({ timeout: 20_000 });
  await expectNoHorizontalOverflow(page);

  const dismiss = coach.getByRole('button', { name: 'Dismiss the getting-started guide' });
  await tabToLocator(page, dismiss, tab, '640-reach-dismiss', trace);
  await page.keyboard.press('Enter');

  const newSessionBtn = page.getByTestId('page-empty').getByRole('button', { name: 'New session…' });
  await expect(newSessionBtn).toBeVisible({ timeout: 10_000 });
  await tabToLocator(page, newSessionBtn, tab, '640-reach-new-session', trace);
  await page.keyboard.press('Enter');

  const dialog = page.getByRole('dialog', { name: 'New session' });
  await assertDialogLayout(page, dialog);
  const axeViolations = await scanDialogA11y(page, '640x800 dark New session');
  await expect(dialog.locator('.provider-card.selected .card-main')).toBeFocused({ timeout: 10_000 });
  await saveShot(page, info, '640-dark-dialog-open');

  // Switch session kind Terminal -> Thread -> Terminal using keyboard arrows.
  const kindGroup = dialog.getByTestId('ns-kind');
  const terminalRadio = kindGroup.getByRole('radio', { name: 'Terminal', exact: true });
  const threadRadio = kindGroup.getByRole('radio', { name: 'Thread', exact: true });
  await tabToLocator(page, terminalRadio, prevTabKey(browserName), '640-back-to-kind', trace);
  await expect(terminalRadio).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await expect(threadRadio).toBeFocused();
  await expect(threadRadio).toHaveAttribute('aria-checked', 'true');
  await expect(dialog.getByRole('button', { name: 'Start thread', exact: true })).toBeVisible();
  await page.keyboard.press('ArrowLeft');
  await expect(terminalRadio).toBeFocused();
  await expect(terminalRadio).toHaveAttribute('aria-checked', 'true');

  // Enter a non-empty opening message (do NOT press Enter, which submits!).
  const promptField = dialog.locator('#ns-prompt');
  await tabToLocator(page, promptField, tab, '640-to-prompt', trace);
  await expect(promptField).toBeFocused();
  await page.keyboard.type('Verify back and return without creating a session');
  await expect(promptField).toHaveValue('Verify back and return without creating a session');

  // Pressing Escape with a draft opens the discard guard. Choose "Keep editing"
  // via keyboard to stay in the dialog with the draft preserved.
  await page.keyboard.press('Escape');
  const confirm = page.getByRole('dialog', { name: 'Discard this new session?' });
  await expect(confirm).toBeVisible({ timeout: 10_000 });
  await expectFullyInViewport(page, confirm, 'Discard confirmation dialog');
  await saveShot(page, info, '640-dark-discard-confirm');

  const keepEditing = confirm.getByRole('button', { name: 'Keep editing', exact: true });
  await tabToLocator(page, keepEditing, tab, '640-keep-editing', trace);
  await page.keyboard.press('Enter');
  await expect(confirm).toHaveCount(0, { timeout: 10_000 });
  await expect(dialog).toBeVisible();
  await expect(promptField).toHaveValue('Verify back and return without creating a session');

  // Now go BACK by confirming Discard via keyboard.
  await page.keyboard.press('Escape');
  await expect(confirm).toBeVisible({ timeout: 10_000 });
  const discard = confirm.getByRole('button', { name: 'Discard', exact: true });
  await tabToLocator(page, discard, tab, '640-discard', trace);
  await page.keyboard.press('Enter');
  await expect(confirm).toHaveCount(0, { timeout: 10_000 });
  await expect(dialog).toHaveCount(0, { timeout: 10_000 });

  // Record exact post-Discard focus before asserting focus return to trigger.
  const postDiscardFocus = await activeSummary(page);
  trace.push({ step: trace.length + 1, phase: '640-after-discard-back', key: 'Enter', ...postDiscardFocus });
  await saveShot(page, info, '640-dark-after-discard');

  await expect(
    newSessionBtn,
    `focus after Discard landed on ${postDiscardFocus.tag} "${postDiscardFocus.name}" instead of "New session…"`,
  ).toBeFocused({ timeout: 10_000 });

  // RETURN into a fresh New session dialog via keyboard Enter and verify the
  // discarded draft did not leak back in, then STOP BEFORE submitting.
  await page.keyboard.press('Enter');
  await assertDialogLayout(page, dialog);
  await expect(promptField).toHaveValue('');
  const startBtn = dialog.getByRole('button', { name: 'Start session', exact: true });
  await tabToLocator(page, startBtn, tab, '640-return-to-start-stop', trace);
  await expect(startBtn).toBeFocused();
  await expect(startBtn).toBeEnabled();
  await saveShot(page, info, '640-dark-dialog-return');

  saveTrace(info, '640-dark', {
    viewport: '640x800',
    colorScheme: 'dark',
    axeViolations,
    postDiscardFocus,
    sessionCreates,
    externalRequests,
    pageErrors,
    trace,
  });

  expect(await page.locator('.toast.error').allTextContents()).toEqual([]);
  expect(sessionCreates, 'must stop before creating any real session').toEqual([]);
  expect(externalRequests, 'must not make any external requests').toEqual([]);
  expect(pageErrors, 'must not emit uncaught page errors').toEqual([]);
});

test('fresh profile at 680x800 (narrow TabBar): visible New button opens dialog over coach, Cancel back, return, nested Browse back, stop before submit', async ({
  page,
  browserName,
}, info) => {
  const { sessionCreates, externalRequests, pageErrors } = await setupFreshProfile(
    page,
    { width: 680, height: 800 },
    'light',
  );
  const tab = nextTabKey(browserName);
  const trace: FocusStop[] = [];

  await page.goto('/#/agents');
  await expect(page.locator('html')).toHaveAttribute('data-scheme', 'light');
  await expect(page.locator('.coach')).toBeVisible({ timeout: 20_000 });
  await expectNoHorizontalOverflow(page);

  // Just above the 640px breakpoint, TabBar is visible with its primary "New"
  // button (aria-label="New session") even on a completely fresh profile.
  const tabBarNew = page.locator('.tabbar').getByRole('button', { name: 'New session', exact: true });
  await expect(tabBarNew).toBeVisible();
  await expectFullyInViewport(page, tabBarNew, 'TabBar New session button');
  await saveShot(page, info, '680-fresh-with-tabbar');

  await tabToLocator(page, tabBarNew, tab, '680-reach-tabbar-new', trace);
  await expect(tabBarNew).toBeFocused();
  await page.keyboard.press('Enter');

  const dialog = page.getByRole('dialog', { name: 'New session' });
  await assertDialogLayout(page, dialog);
  await expect(dialog.locator('.provider-card.selected .card-main')).toBeFocused({ timeout: 10_000 });
  await saveShot(page, info, '680-dialog-open-1');

  // Go BACK via Cancel button using keyboard.
  const cancelBtn = dialog.getByRole('button', { name: 'Cancel', exact: true });
  await tabToLocator(page, cancelBtn, tab, '680-to-cancel', trace);
  await page.keyboard.press('Enter');
  await expect(dialog).toHaveCount(0, { timeout: 10_000 });
  await expect(tabBarNew).toBeFocused({ timeout: 10_000 });
  await saveShot(page, info, '680-after-cancel-back');

  // RETURN via keyboard Enter on TabBar New button.
  await page.keyboard.press('Enter');
  await assertDialogLayout(page, dialog);

  // Expand Options and open nested FolderPicker ("Browse…"), then Escape back
  // into New session and verify focus stays inside New session without closing it.
  const optionsBtn = dialog.getByTestId('ns-options');
  await tabToLocator(page, optionsBtn, tab, '680-return-to-options', trace);
  await page.keyboard.press('Enter');
  await expect(optionsBtn).toHaveAttribute('aria-expanded', 'true');

  const browseBtn = dialog.getByRole('button', { name: 'Browse…', exact: true }).first();
  await tabToLocator(page, browseBtn, tab, '680-to-browse', trace);
  await expect(browseBtn).toBeFocused();
  await page.keyboard.press('Enter');

  const picker = page.getByRole('dialog', { name: 'Choose working folder' });
  await expect(picker).toBeVisible({ timeout: 10_000 });
  await expectFullyInViewport(page, picker, 'Choose working folder dialog');
  await page.keyboard.press('Escape');
  await expect(picker).toHaveCount(0, { timeout: 10_000 });
  await expect(dialog).toBeVisible();
  await expect(browseBtn).toBeFocused({ timeout: 10_000 });

  // Reach Start session via keyboard and STOP BEFORE submitting.
  const startBtn = dialog.getByRole('button', { name: 'Start session', exact: true });
  await tabToLocator(page, startBtn, tab, '680-to-start-stop', trace);
  await expect(startBtn).toBeFocused();
  await expect(startBtn).toBeEnabled();
  await saveShot(page, info, '680-dialog-return-stop');

  saveTrace(info, '680-light', {
    viewport: '680x800',
    colorScheme: 'light',
    sessionCreates,
    externalRequests,
    pageErrors,
    trace,
  });

  expect(await page.locator('.toast.error').allTextContents()).toEqual([]);
  expect(sessionCreates, 'must stop before creating any real session').toEqual([]);
  expect(externalRequests, 'must not make any external requests').toEqual([]);
  expect(pageErrors, 'must not emit uncaught page errors').toEqual([]);
});

test('fresh profile at 390x844 (light): keyboard BottomNav to Home visible New session button, back, return to Agents, and stop before submit', async ({
  page,
  browserName,
}, info) => {
  const { sessionCreates, externalRequests, pageErrors } = await setupFreshProfile(
    page,
    { width: 390, height: 844 },
    'light',
  );
  const tab = nextTabKey(browserName);
  const trace: FocusStop[] = [];

  await page.goto('/#/agents');
  await expect(page.locator('.coach')).toBeVisible({ timeout: 20_000 });

  // Navigate to Home via the visible BottomNav "Home" button using keyboard only.
  const homeNav = page.locator('nav.bottomnav button[data-nav-id="home"]');
  await expect(homeNav).toBeVisible();
  await tabToLocator(page, homeNav, tab, '390-home-nav', trace);
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/#\/home$/);

  // Fresh Home starts with an empty space and quick-pin buttons; keyboard-pin
  // "Agents" to reveal its visible "New session" button.
  const pinAgents = page.locator('#app-content').getByRole('button', { name: 'Agents', exact: true });
  await expect(pinAgents).toBeVisible({ timeout: 15_000 });
  await expectNoHorizontalOverflow(page);
  await tabToLocator(page, pinAgents, tab, '390-home-pin-agents', trace);
  await page.keyboard.press('Enter');

  const homeNewSession = page.locator('#app-content').getByRole('button', { name: 'New session', exact: true });
  await expect(homeNewSession).toBeVisible({ timeout: 15_000 });
  await expectNoHorizontalOverflow(page);
  await saveShot(page, info, '390-home-fresh');

  await tabToLocator(page, homeNewSession, tab, '390-home-reach-new-session', trace);
  await expect(homeNewSession).toBeFocused();
  await page.keyboard.press('Enter');

  const dialog = page.getByRole('dialog', { name: 'New session' });
  await assertDialogLayout(page, dialog);
  await expect(dialog.locator('.provider-card.selected .card-main')).toBeFocused({ timeout: 10_000 });

  // Go BACK via Escape; verify focus returns to Home's visible New session button.
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0, { timeout: 10_000 });
  await expect(homeNewSession).toBeFocused({ timeout: 10_000 });

  // RETURN into New session via keyboard Enter, reach Start session, STOP BEFORE submit.
  await page.keyboard.press('Enter');
  await assertDialogLayout(page, dialog);
  const startBtn = dialog.getByRole('button', { name: 'Start session', exact: true });
  await tabToLocator(page, startBtn, tab, '390-home-return-to-start-stop', trace);
  await expect(startBtn).toBeFocused();
  await expect(startBtn).toBeEnabled();
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0, { timeout: 10_000 });

  // Navigate back to Agents via visible BottomNav "Agents" button: FirstRunCoach is still intact.
  const agentsNav = page.locator('nav.bottomnav button[data-nav-id="agents"]');
  await tabToLocator(page, agentsNav, tab, '390-home-back-to-agents', trace);
  await page.keyboard.press('Enter');
  await expect(page).toHaveURL(/#\/agents$/);
  await expect(page.locator('.coach')).toBeVisible({ timeout: 15_000 });

  saveTrace(info, '390-home-roundtrip', {
    viewport: '390x844',
    colorScheme: 'light',
    sessionCreates,
    externalRequests,
    pageErrors,
    trace,
  });

  expect(await page.locator('.toast.error').allTextContents()).toEqual([]);
  expect(sessionCreates, 'must stop before creating any real session').toEqual([]);
  expect(externalRequests, 'must not make any external requests').toEqual([]);
  expect(pageErrors, 'must not emit uncaught page errors').toEqual([]);
});
