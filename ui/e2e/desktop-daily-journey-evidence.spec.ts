import { expect, test, type Locator, type Page } from '@playwright/test';
import { writeFile } from 'node:fs/promises';
import { dailyFixture, draft, sha } from './dailyJourneyFixtures';

test.use({ serviceWorkers: 'block', reducedMotion: 'reduce', actionTimeout: 8500 });
const revision = process.env.OTTO_JOURNEY_LABEL;
test.skip(!revision, 'opt in to a paired production UI measurement');

// macOS WebKit uses Option+Tab to include all controls.
const nextControl = () => test.info().project.name === 'desktop-webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab';

async function tabTo(page: Page, target: Locator) {
  const seen = new Set<string>();
  for (let i = 0; i < 150; ++i) {
    if (await target.evaluate(el => el === document.activeElement)) return i;
    const position = await page.evaluate(() => {
      const active = document.activeElement;
      return String(active?.tagName) + '/' + Array.from(document.querySelectorAll('*')).indexOf(active!);
    });
    if (seen.has(position)) throw new Error('Tab cycle without reaching ' + target);
    seen.add(position);
    await page.keyboard.press(nextControl());
  }
  throw new Error('No keyboard path to ' + target);
}

// Keep the original Tab walk intact for comparisons. The alternate route
// explicitly selects a palette result and never relies on the first match.
const modes = process.env.OTTO_JOURNEY_PALETTE ? ['palette'] : ['pointer', 'keyboard', 'narrow'];
for (const mode of modes) {
  for (const journey of ['return', 'build', 'draft', 'follow', 'retry', 'recovery']) {
    if (mode === 'palette' && revision === 'base3' && journey !== 'return') continue;
    test(journey + ' by ' + mode, async ({ page }, info) => {
      test.setTimeout(45000);
      await page.setViewportSize({ width: 1440, height: 900 });
      const state = await dailyFixture(page, journey);
      if (mode === 'narrow') await page.setViewportSize({ width: 820, height: 644 });
      const commands: string[] = [];
      const actions: string[] = [];
      const activate = async (target: Locator, name: string) => {
        await expect(target).toBeVisible();
        if (mode === 'keyboard' || mode === 'palette') {
          const tabs = await tabTo(page, target);
          commands.push(...Array(tabs).fill(nextControl()), 'Enter');
          await page.keyboard.press('Enter');
        } else {
          commands.push('Click');
          await target.click();
        }
        actions.push(name);
      };
      const inspect = page.getByRole('button', { name: 'View change', exact: true });
      const follow = page.getByRole('button', { name: 'Follow up…' });
      const legacy = revision === 'base3';
      const build = journey === 'build' || journey === 'retry' || journey === 'recovery';
      const recoverDiff = async (root: Page | Locator) => {
        const retry = root.getByRole('button', { name: 'Retry', exact: true });
        await expect(retry).toBeVisible();
        await expect(page.getByText('Edition 5', { exact: true })).toHaveCount(0);
        expect(state.destinations.at(-1)).toBe('commit:' + sha);
        await activate(retry, 'Retry');
      };
      const palette = async (text: string, title: string) => {
        await page.keyboard.press('Meta+k');
        const field = page.getByRole('combobox', { name: 'Search commands' });
        await expect(field).toBeFocused();
        await page.keyboard.type(text);
        await expect(page.locator('[data-cmd][aria-selected="true"]')).toContainText(title);
        if (process.env.OTTO_JOURNEY_SHOTS) await page.screenshot({ path: info.outputPath('palette.png'), animations: 'disabled' });
        await page.keyboard.press('Enter');
        commands.push('Meta+k', ...text, 'Enter');
        actions.push('Open palette', title);
      };
      const home = page.locator('[data-nav-id="home"]:visible').first();
      const ask = page.getByRole('button', { name: 'Ask an agent to fix' });
      await page.screenshot({ path: info.outputPath('start.png') });
      const missing = legacy && (journey === 'retry' || journey === 'follow');
      if (missing) expect(await (journey === 'follow' ? follow : inspect).count()).toBe(0);
      let lost = false;
      const start = performance.now();
      if (!missing) {
        if (mode === 'palette' && (journey === 'draft' || journey === 'follow')) {
          const first = page.getByTestId('security-finding-group').first();
          await palette('findings', 'Go to findings');
          await expect(first.locator('.sec-row-toggle')).toBeFocused();
          await expect(first.locator('.sec-select-box')).not.toBeChecked();
          await expect(page.getByTestId('ide-agent-composer')).toBeHidden();
        }
        if (journey === 'return') {
          if (mode === 'palette') await palette('hom', 'Go to Home');
          else await activate(home, 'Home');
          await expect(page).toHaveURL(/#\/home/);
          await expect(page.getByRole('heading', { name: 'Home' }).first()).toBeVisible();
          if (mode === 'keyboard' || mode === 'palette') {
            commands.push('Meta+Shift+ArrowLeft');
            actions.push('Back');
            await page.keyboard.press('Meta+Shift+ArrowLeft');
          } else await activate(page.getByRole('button', { name: 'Go back', exact: true }).first(), 'Back');
          await expect(state.composer).toBeVisible();
          if (mode === 'palette') await expect(state.composer).toBeFocused();
          lost = (await state.composer.inputValue()) !== draft;
          await expect(page).toHaveURL(/#\/threads\/review-local/);
        } else if (build && legacy) {
          await activate(page.locator('[data-nav-id="git"]:visible').first(), 'Git');
          await expect(page.locator('.git-tab-new')).toBeVisible();
          if (!await page.locator('.git-tab-name', { hasText: 'Menu' }).count()) {
            await activate(page.locator('.git-tab-new'), 'Open repository');
            const item = page.getByRole('menuitem', { name: 'Menu' }).first();
            if (mode === 'keyboard') {
              await expect(item).toBeVisible();
              await expect(page.locator('.ctx-search-input')).toBeFocused();
              await page.keyboard.press('Enter');
              commands.push('Enter');
              actions.push('Menu');
            } else await activate(item, 'Menu');
          }
          const revisionRow = page.locator('[data-sha="' + sha + '"] .graph-select');
          if (mode === 'keyboard') {
            await expect(revisionRow).toBeVisible();
            const tabs = await tabTo(page, page.locator('.graph-select[tabindex="0"]'));
            commands.push(...Array(tabs).fill(nextControl()), 'ArrowDown');
            await page.keyboard.press('ArrowDown');
            actions.push('Revision 5');
            await expect(revisionRow).toBeFocused();
          } else await activate(revisionRow, 'Revision 5');
          if (journey === 'recovery') await recoverDiff(page);
          await expect(page.getByText('Edition 5', { exact: true }).first()).toBeVisible();
          expect(state.destinations).toContain('commit:' + sha);
        } else if (build) {
          if (mode === 'palette') await palette('view ch', 'View change for build #5');
          else await activate(inspect, 'View change');
          const change = page.getByRole('dialog', { name: 'Build change' });
          if (journey === 'retry') {
            const retry = change.getByRole('button', { name: 'Retry' });
            await expect(retry).toBeVisible();
            expect(state.destinations).toEqual([]);
            await activate(retry, 'Retry');
          }
          if (journey === 'recovery') await recoverDiff(change);
          await expect(change).toContainText(sha);
          await expect(change).toContainText('Publish edition 5');
          await expect(change).toContainText('Edition 5');
          expect(state.destinations).toEqual(Array(journey === 'recovery' ? 2 : 1).fill('commit:' + sha));
        } else if (journey === 'draft') {
          if (!legacy && mode === 'keyboard') await expect(page.getByRole('button', { name: 'Back to IDE' })).toBeFocused();
          await activate(ask, 'Ask an agent to fix');
          await expect(page.getByTestId('ide-agent-composer')).toHaveValue(/sample-00001[\s\S]*sample\.txt/);
        } else {
          await activate(follow, 'Follow up');
          const dialog = page.getByRole('dialog', { name: 'Follow up on finding' });
          await expect(dialog.getByLabel('Description')).toBeVisible();
          await expect(dialog.getByLabel('Description')).toHaveValue(/Report · record/);
        }
      }
      const elapsed = performance.now() - start;
      await page.screenshot({ path: info.outputPath('end.png'), animations: 'disabled' });
      const expected = journey === 'return' ? ['threads', 'home', 'threads'] :
        build && legacy && !missing ? ['ci', 'git'] :
        build ? ['ci'] : ['ide'];
      const wrongDestination = JSON.stringify(expected) !== JSON.stringify(state.transitions) ||
        (build && !missing && state.destinations.at(-1) !== 'commit:' + sha);
      await writeFile(info.outputPath('measurement.json'), JSON.stringify({
        revision, journey, mode, status: missing ? 'no-direct-control' : 'complete', elapsedMs: missing ? null : elapsed,
        actions, commands, transitions: state.transitions, blocked: state.writes, lost, wrongDestination,
        repeatedSelections: actions.filter((action, i) => actions.indexOf(action) !== i),
        localSaves: state.localSaves, destinations: state.destinations,
      }, null, 2));
      // v0.7.25 also tries a fetch on opening the repository. The fixture
      // returns 405 locally and records it separately from delivered writes.
      const legacyFetch = legacy && build ? 'POST /repos/menu-local/fetch' : undefined;
      expect(state.writes.filter(x => x !== legacyFetch)).toEqual([]);
      expect(wrongDestination).toBe(false);
      expect(lost).toBe(false);
    });
  }
}

// Home → Back → Retry on a thread whose first draft PUT failed. Retry
// unmounts the failed status and the button that held focus, so once the
// save settles a lost focus returns to this thread's composer; a field the
// person chose while it was in flight keeps it, and a second failure lands on
// the new Retry. Nothing saves on its own: exactly the failed PUT and the one
// the person retried, each with the exact text.
if (revision !== 'base3') {
  const retryVariants = {
    composer: 'returns focus to the composer',
    elsewhere: 'leaves focus on a field chosen meanwhile',
    again: 'that fails again focuses the new Retry',
  } as const;
  for (const [variant, title] of Object.entries(retryVariants)) {
    test('draft Retry after Home and Back ' + title, async ({ page }) => {
      test.setTimeout(45000);
      await page.setViewportSize({ width: 1440, height: 900 });
      const state = await dailyFixture(page, 'return');
      const saves: string[] = [];
      let release = () => {};
      const held = new Promise<void>(resolve => (release = resolve));
      // Registered after the thread mock, so it sees every draft PUT first;
      // the first one is still in its 450 ms debounce here.
      await page.route('**/api/v1/runtime-sessions/review-local/draft', async r => {
        if (r.request().method() !== 'PUT') return r.fallback();
        saves.push((r.request().postDataJSON() as { draft: { text: string } }).draft.text);
        if (saves.length === 1 || variant === 'again') return r.fulfill({ status: 503, json: { message: 'The saved draft is temporarily unavailable.' } });
        if (variant === 'elsewhere') await held;
        return r.fallback();
      });
      const status = page.getByTestId('runtime-draft-status');
      const retry = status.getByRole('button', { name: 'Retry', exact: true });
      await expect(retry).toBeVisible();
      await page.locator('[data-nav-id="home"]:visible').first().click();
      await expect(page.getByRole('heading', { name: 'Home' }).first()).toBeVisible();
      await page.getByRole('button', { name: 'Go back', exact: true }).first().click();
      await expect(state.composer).toHaveValue(draft);
      await expect(state.composer).toBeFocused();
      await expect(retry).toBeVisible();
      expect(saves).toHaveLength(1);
      // A pointer Retry is the recorded journey. The second failure uses the
      // keyboard so the button surely held focus in both engines.
      if (variant === 'again') {
        await retry.focus();
        await page.keyboard.press('Enter');
      } else await retry.click();
      await expect.poll(() => saves.length).toBe(2);
      const other = page.getByTestId('threads-search');
      if (variant === 'elsewhere') {
        await other.click();
        await expect(other).toBeFocused();
        release();
      }
      await expect(status).toHaveAttribute('data-state', variant === 'again' ? 'error' : 'saved');
      // Past the focus hand-off and the 450 ms edit debounce: no late move, no third PUT.
      await page.waitForTimeout(700); // ui-guards: allow — proves no late focus move and no third PUT
      const active = await page.evaluate(() => [document.activeElement?.tagName, document.activeElement?.getAttribute('aria-label') ?? document.activeElement?.textContent?.trim()].join(' '));
      await writeFile(test.info().outputPath('focus.json'), JSON.stringify({ variant, active, saves: saves.length, localSaves: state.localSaves }, null, 2));
      if (variant === 'composer') await expect(state.composer).toBeFocused();
      if (variant === 'elsewhere') await expect(other).toBeFocused();
      if (variant === 'again') await expect(retry).toBeFocused();
      expect(saves).toEqual([draft, draft]);
      expect(state.localSaves).toEqual(['Thread draft', 'Thread draft']);
      await expect(state.composer).toHaveValue(draft);
      expect(state.writes).toEqual([]);
      expect(state.transitions).toEqual(['threads', 'home', 'threads']);
    });
  }
}


// Reopening the palette on a different page must never offer the previous
// report or build, or fetch its revision.
if (process.env.OTTO_JOURNEY_PALETTE && revision !== 'base3') {
  test('findings command only moves focus and retires with the results', async ({ page }) => {
    const state = await dailyFixture(page, 'draft');
    const first = page.getByTestId('security-finding-group').first();
    const row = first.locator('.sec-row-toggle');
    const command = page.getByRole('option').filter({ hasText: 'Go to findings' });
    async function open() {
      await page.keyboard.press('Meta+k');
      const input = page.getByRole('combobox', { name: 'Search commands' });
      await expect(input).toBeFocused();
      await page.keyboard.type('findings');
      await expect(input).toHaveValue('findings');
    }
    await row.click();
    await expect(row).toHaveAttribute('aria-expanded', 'false');
    await open();
    await expect(command).toHaveAttribute('aria-selected', 'true');
    await page.keyboard.press('Enter');
    await expect(row).toBeFocused();
    await expect(row).toHaveAttribute('aria-expanded', 'false');
    await expect(first.locator('.sec-select-box')).not.toBeChecked();
    const filter = page.getByLabel('Search findings', { exact: true });
    await filter.fill('no results here');
    await expect(first).toHaveCount(0);
    await open();
    await expect(command).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(filter).toHaveValue('no results here');
    await filter.clear();
    await expect(row).toBeVisible();
    await page.locator('[data-nav-id="home"]:visible').first().click();
    await expect(page).toHaveURL(/#\/home/);
    // Start typing even if Home is still loading. The report command must
    // retire by the time Home renders without interrupting the new query.
    await open();
    await expect(page.locator('h1').filter({ hasText: 'Home' }).first()).toBeVisible();
    await expect(page.getByRole('combobox', { name: 'Search commands' })).toHaveValue('findings');
    await expect(command).toHaveCount(0);
    await page.keyboard.press('Escape');
    expect(state.writes).toEqual([]);
  });

  test('build command retires when leaving Jenkins', async ({ page }) => {
    const state = await dailyFixture(page, 'build');
    const open = async () => {
      await page.keyboard.press('Meta+k');
      const input = page.getByRole('combobox', { name: 'Search commands' });
      await expect(input).toBeFocused();
      await page.keyboard.type('view ch');
      await expect(input).toHaveValue('view ch');
    };
    const command = page.getByRole('option').filter({ hasText: 'View change for build #5' });
    await open();
    await expect(command).toHaveCount(1);
    await page.keyboard.press('Escape');
    await page.locator('[data-nav-id="home"]:visible').first().click();
    await expect(page.getByRole('heading', { name: 'Home' }).first()).toBeVisible();
    await open();
    await expect(command).toHaveCount(0);
    await page.keyboard.press('Escape');
    expect(state.destinations).toEqual([]);
    expect(state.writes).toEqual([]);
  });
}
