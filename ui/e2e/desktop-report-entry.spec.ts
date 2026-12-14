import { expect, test } from '@playwright/test';
import { dailyFixture } from './dailyJourneyFixtures';
import { expectFullyInViewport } from './helpers';

test.use({ serviceWorkers: 'block', reducedMotion: 'reduce' });

for (const [label, draft, separator] of [
  ['two lines', 'Keep this draft unsent.\nLine two stays here.', '\n'],
  ['trailing spaces', 'Keep these spaces.  ', '\n'],
  ['trailing blank lines', 'Keep these lines.  \n\n', ''],
] as const) {
  test('preparing a report draft preserves ' + label + ' and focuses the open composer', async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    const state = await dailyFixture(page, 'draft');
    await page.getByRole('button', { name: 'Back to IDE', exact: true }).click();
    await page.getByTestId('ide-toggle-agent').click();
    const composer = page.getByTestId('ide-agent-composer');
    await composer.fill(draft);
    await expect(composer).toHaveValue(draft);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const ask = page.getByRole('button', { name: 'Ask an agent to fix' });
    await expect(ask).toBeVisible();
    await expect(composer).toBeHidden();
    await ask.click();
    await expect(composer).toBeVisible();
    await expect(composer).toBeFocused();
    await expect(composer).toHaveValue(/sample-00001[\s\S]*sample\.txt/);
    const prepared = await composer.inputValue();
    expect(prepared.slice(0, prepared.indexOf('Review and propose'))).toBe(draft + separator);
    // Removing just the added text should recover every character of the prior draft.
    await composer.evaluate((el, start) => {
      if (!(el instanceof HTMLTextAreaElement)) throw new Error('Expected the agent composer');
      el.setSelectionRange(start, el.value.length);
    }, draft.length);
    await page.keyboard.press('Backspace');
    await expect(composer).toHaveValue(draft);
    expect(state.writes).toEqual([]);
  });
}

for (const timing of ['during activation', 'before the next paint']) {
  test('preparing a report draft keeps an edit focused ' + timing, async ({ page }) => {
    // A docked composer can coexist with another field. A modal must take focus.
    await page.setViewportSize({ width: 1440, height: 900 });
    const state = await dailyFixture(page, 'draft');
    const ask = page.getByRole('button', { name: 'Ask an agent to fix' });
    // Model an independent shell field outside the report that stays mounted
    // through the route change. Move the caret before the pending autofocus.
    await ask.evaluate((button, when) => {
      const field = document.createElement('input');
      field.id = 'other-active-edit';
      field.value = 'Keep editing';
      document.body.append(field);
      const edit = () => { field.focus(); field.setSelectionRange(2, 4); };
      button.addEventListener('click', () => {
        if (when === 'during activation') edit();
        else requestAnimationFrame(edit);
      }, { once: true });
    }, timing);
    await ask.click();
    const composer = page.getByTestId('ide-agent-composer');
    await expect(composer).toBeVisible();
    await expect(page.getByRole('dialog', { name: 'AI coding agent' })).toHaveCount(0);
    await expect(composer).toHaveValue(/sample-00001[\s\S]*sample\.txt/);
    await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    const field = page.locator('#other-active-edit');
    await expect(field).toBeFocused();
    await page.keyboard.type('y');
    await expect(field).toHaveValue('Key editing');
    expect(state.writes).toEqual([]);
  });
}

test('preparing a report draft keeps focus in the agent drawer on a compact screen', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  const state = await dailyFixture(page, 'draft');
  await page.getByRole('button', { name: 'Ask an agent to fix' }).click();
  const drawer = page.getByRole('dialog', { name: 'AI coding agent' });
  await expect(drawer).toHaveAttribute('aria-modal', 'true');
  await expect(drawer.getByTestId('ide-agent-composer')).toHaveValue(/sample-00001[\s\S]*sample\.txt/);
  await expect(drawer.locator(':focus')).toHaveCount(1);
  expect(state.writes).toEqual([]);
});

test('the focus hint tracks changes to the filtered results without stealing focus', async ({ page }) => {
  const state = await dailyFixture(page, 'draft-pair');
  const jump = page.getByRole('button', { name: 'Go to findings', exact: true });
  const search = page.getByRole('searchbox', { name: 'Search findings', exact: true });
  const groups = page.getByTestId('security-finding-group');
  await expect(groups).toHaveCount(2);
  await jump.focus();
  await page.keyboard.press('ArrowDown');
  await expect(jump).toBeFocused();
  await expect(jump).not.toHaveAttribute('aria-keyshortcuts');
  // Change the view without moving focus into the field, as on a refresh.
  const update = (value: string) => search.evaluate((el, text) => {
    (el as HTMLInputElement).value = text;
    el.dispatchEvent(new Event('input', { bubbles: true }));
  }, value);
  await update('sample.txt');
  await expect(groups).toHaveCount(1);
  await expect(jump).toHaveAttribute('aria-keyshortcuts', 'ArrowDown');
  await update('');
  await expect(groups).toHaveCount(2);
  await expect(jump).not.toHaveAttribute('aria-keyshortcuts');
  await expect(jump).toBeFocused();
  await update('no matching record');
  await expect(jump).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Back to IDE' })).toBeFocused();
  await expect(page.getByTestId('ide-agent-composer')).toBeHidden();
  expect(state.writes).toEqual([]);
});

for (const theme of ['light', 'dark']) {
  test('a single expanded result offers a focus-only path to its draft button in ' + theme, async ({ page }, info) => {
    await page.addInitScript(mode => {
      localStorage.setItem('otto_theme', 'native');
      localStorage.setItem('otto_scheme', mode);
    }, theme);
    const state = await dailyFixture(page, 'draft');
    const back = page.getByRole('button', { name: 'Back to IDE' });
    const jump = page.getByRole('button', { name: 'Go to findings', exact: true });
    const action = page.getByRole('button', { name: 'Ask an agent to fix' });
    const toggle = page.getByTestId('security-finding-group').locator('.sec-row-toggle');
    const composer = page.getByTestId('ide-agent-composer');
    const reverse = info.project.name === 'desktop-webkit' && process.platform === 'darwin' ? 'Shift+Alt+Tab' : 'Shift+Tab';
    await expect(back).toBeFocused();
    await toggle.click();
    await expect(action).toHaveCount(0);
    await back.focus();
    await page.keyboard.press(reverse);
    await expect(jump).toBeFocused();
    await expect(jump.locator('span')).toHaveCount(0);
    await page.keyboard.press('ArrowDown');
    await expect(jump).toBeFocused();
    await expect(toggle).toHaveAttribute('aria-expanded', 'false');
    await toggle.click();
    for (const width of [390, 1440]) {
      await page.setViewportSize({ width, height: 844 });
      await back.focus();
      await page.keyboard.press(reverse);
      await expect(jump).toBeFocused();
      await expect(jump).toHaveAttribute('aria-keyshortcuts', 'ArrowDown');
      await expect(jump).toHaveAccessibleDescription('Down arrow focuses the draft button');
      await expectFullyInViewport(page, jump.locator('span'), 'Draft shortcut');
      await page.screenshot({ path: info.outputPath('shortcut-' + width + '.png'), animations: 'disabled' });
      await page.keyboard.press('ArrowDown');
      await expect(action).toBeFocused();
      await expect(action).toBeInViewport();
      await expect(composer).toBeHidden();
      await expect(page.locator('.sec-select-box').first()).not.toBeChecked();
    }
    await page.keyboard.press('Enter');
    await expect(composer).toBeFocused();
    await expect(composer).toHaveValue(/sample-00001[\s\S]*sample\.txt/);
    expect(state.writes).toEqual([]);
  });

  test('reverse Tab offers a focus-only jump to visible results in ' + theme, async ({ page }, info) => {
    await page.addInitScript(mode => {
      localStorage.setItem('otto_theme', 'native');
      localStorage.setItem('otto_scheme', mode);
    }, theme);
    const state = await dailyFixture(page, 'draft');
    const back = page.getByRole('button', { name: 'Back to IDE' });
    const jump = page.getByRole('button', { name: 'Go to findings', exact: true });
    const group = page.getByTestId('security-finding-group').first();
    const toggle = group.locator('.sec-row-toggle');
    const expanded = await toggle.getAttribute('aria-expanded');
    const tab = info.project.name === 'desktop-webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab';
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await expect(back).toBeFocused();
      await page.keyboard.press('Shift+' + tab);
      await expect(jump).toBeFocused();
      await expectFullyInViewport(page, jump, 'Jump to findings');
      await page.screenshot({ path: info.outputPath('jump-' + width + '.png'), animations: 'disabled' });
      if (width === 1440) {
        await page.keyboard.press(tab);
        await expect(back).toBeFocused();
      }
    }
    await page.keyboard.press('Enter');
    await expect(toggle).toBeFocused();
    await expect(toggle).toHaveAttribute('aria-expanded', expanded!);
    await expect(group.locator('.sec-select-box')).not.toBeChecked();
    await expect(page.getByTestId('ide-agent-composer')).toBeHidden();
    const filter = page.getByRole('searchbox', { name: 'Search findings', exact: true });
    await filter.fill('no matching record');
    await expect(jump).toHaveCount(0);
    await filter.clear();
    await expect(jump).toHaveCount(1);
    await expect(filter).toBeFocused();
    expect(state.writes).toEqual([]);
  });

  test('saved report controls stay reachable on compact screens in ' + theme, async ({ page }, info) => {
    await page.addInitScript(mode => {
      localStorage.setItem('otto_theme', 'native');
      localStorage.setItem('otto_scheme', mode);
    }, theme);
    await page.setViewportSize({ width: 1440, height: 900 });
    const state = await dailyFixture(page, 'draft');
    const action = page.getByRole('button', { name: 'Ask an agent to fix' });
    const guidance = page.getByRole('region', { name: 'Review guidance' });
    await expect(page.getByRole('button', { name: 'Back to IDE' })).toBeFocused();
    for (const [width, height] of [[820, 644], [390, 844]]) {
      await page.setViewportSize({ width, height });
      await expect(guidance).toContainText('Next step');
      await page.screenshot({ path: info.outputPath('report-' + width + '.png'), animations: 'disabled' });
      await expectFullyInViewport(page, action, 'Draft action');
      await expect(action).toBeInViewport({ ratio: 1 });
      await expect.poll(() => page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth)).toBeLessThanOrEqual(1);
      for (const element of [action, guidance, page.getByTestId('security-finding-group')]) {
        expect(await element.evaluate(el => el.scrollWidth - el.clientWidth)).toBeLessThanOrEqual(1);
      }
    }
    await guidance.scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, guidance, 'Review guidance');
    await page.screenshot({ path: info.outputPath('guidance.png'), animations: 'disabled' });
    await action.click();
    await expect(page.getByTestId('ide-agent-composer')).toHaveValue(/sample-00001[\s\S]*sample\.txt/);
    expect(state.writes).toEqual([]);
  });
}
