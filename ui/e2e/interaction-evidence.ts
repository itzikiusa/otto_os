import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { pointerDestinations } from './layout-sound';

// Keep recovery separate from success. A useful fallback can still leave the
// original operation unavailable. Attach evidence to the actual test step.
type Outcome = { completed: true } | {
  completed: false;
  dependency: string;
  nextStep: string;
  offline: 'worked' | 'unavailable';
  offlineRoute?: string;
};

function buildId() {
  const git = (...args: string[]) => execFileSync('git', args, { encoding: 'utf8' }).trim();
  const revision = git('rev-parse', 'HEAD');
  const paths = ['--', 'src', 'index.html', 'public'];
  const files = [git('diff', '--name-only', 'HEAD', ...paths), git('ls-files', '--others', '--exclude-standard', ...paths)].filter(Boolean).join('\n');
  const hash = createHash('sha256');
  if (files) for (const file of files.split('\n')) {
    hash.update(file);
    if (existsSync(file)) hash.update(readFileSync(file));
  }
  const version = JSON.parse(readFileSync('../apps/desktop/src-tauri/tauri.conf.json', 'utf8')).version;
  return { sourceVersion: version, revision, uiChanges: files ? hash.digest('hex') : null, preview: process.env.OTTO_E2E_PREVIEW === '1' };
}

const builds = new WeakMap<TestInfo, ReturnType<typeof buildId>>();

export async function recordTask(page: Page, task: string, outcome: Outcome, actions?: Locator, revealTabs = false) {
  const info = test.info();
  const browser = page.context().browser();
  if (!builds.has(info)) builds.set(info, buildId());
  const device = await page.evaluate(() => ({
    route: location.hash.split('?')[0], layoutWidth: innerWidth, layoutHeight: innerHeight,
    visibleWidth: visualViewport?.width, visibleHeight: visualViewport?.height, top: visualViewport?.offsetTop,
    keyboard: document.documentElement.dataset.kb === 'open', standalone: matchMedia('(display-mode: standalone)').matches,
  }));
  let hits: Awaited<ReturnType<typeof pointerDestinations>> = [];
  try {
    if (actions) await expect.poll(async () => {
      hits = await pointerDestinations(actions, revealTabs);
      return hits.length ? hits.filter(h => !h.ok) : ['No actions found'];
    }, { message: task }).toEqual([]);
  } finally {
    const reached = !actions || (hits.length > 0 && hits.every(h => h.ok));
    const evidence = {
      task, project: info.project.name, engine: browser?.browserType().name(), engineVersion: browser?.version(), emulated: true,
      build: builds.get(info), ...device, ...outcome, completed: outcome.completed && reached, hits,
    };
    await info.attach(task, { body: JSON.stringify(evidence, null, 2), contentType: 'application/json' });
  }
}

export async function checkToolbars(page: Page) {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  });
  for (const route of ['agents', 'threads', 'connections', 'usage', 'settings/providers', 'git/rep_otto/history']) {
    // Change the search part too, so navigation cannot sample the previous
    // header during a hash-only route switch. Agents uses its list header
    // directly on tablet and desktop.
    await page.goto('/?toolbar=' + encodeURIComponent(route) + '#/' + route);
    const header = page.locator(route === 'agents'
      ? '.agents-page .page-header-bar:visible, [data-testid=agents-inbox] .side-pane-head:visible'
      : '.page-header-bar:visible').first();
    await expect(header).toBeVisible();
    if (route.startsWith('git/')) {
      await expect(page.locator('.wip-row')).toBeVisible();
      const close = page.getByRole('button', { name: 'Close Changes', exact: true });
      if (await close.isVisible()) await close.click();
    }
    await recordTask(page, 'Toolbar ' + route, { completed: true }, header.locator('button:enabled:visible'), true);
  }
}
