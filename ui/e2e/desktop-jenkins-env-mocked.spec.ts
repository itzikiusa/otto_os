import { test, expect, type Page, type Route } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { openPage } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// The build page's Environments tab against a stand-in controller: every
// /jenkins/** call is answered here (page.route), as in
// desktop-jenkins-mocked.spec.ts. Five environments (two production rows on
// build 368 with one approver, three staging rows on build 370 without one,
// one of them falling back to the deploy commit's author, one failing), and a
// source repository of twelve refs in mixed naming schemes, one undated.
// Asserts the By column, the refs' order and times, and that a reopen after a
// reload paints the kept read at once while the delayed read runs.
// Screenshots go to OTTO_E2E_SHOTS when set.
// ─────────────────────────────────────────────────────────────────────────────

test.describe.configure({ mode: 'serial', timeout: 90_000 });
const SHOTS = process.env.OTTO_E2E_SHOTS ?? '';
const NOW = Date.now();
const ago = (min: number) => new Date(NOW - min * 60_000).toISOString();
const JOB = 'deploy-svc';
const CTL = { id: 'c1', name: 'ci-dev', url: 'https://c1.example.com/', username: 'otto', has_token: true, environment: 'dev', allow_private: false, created_at: '2026-11-28T00:00:00Z', updated_at: '2026-11-28T00:00:00Z' };
const sum = (number: number) => ({ number, result: 'SUCCESS', building: false, timestamp: NOW - 3_600_000, duration_ms: 4000 });
const commit = (sha: string, author: string, min: number, subject = 'deploy svc') => ({ sha, subject, author, date: ago(min) });

const LONG = 'Maximiliana Konstantinopoulou-Vanderbilt';
const APPROVER = 'Dana Reviewer';
const env = (name: string, extra: Record<string, unknown>) => ({
  name, branch: name, path: 'apps/svc', version_path: 'apps/svc/values.yaml', web_url: 'https://git.example.com/acme/deploy/src/' + name, ...extra,
});
const LINK = {
  deploy_repo: 'git@git.example.com:acme/deploy.git', version_file: 'values.yaml', version_key: 'image.tag',
  source_repo: 'git@git.example.com:acme/svc.git', releases_filter: '',
  environments: ['production-eu', 'production-us', 'staging', 'staging-2', 'staging-3'].map((n) => env(n, {})),
};
const ROWS = [
  env('production-eu', { version: '1.42.0-368', build: 368, source_commit: 'aa11', changed: commit('d1d1d1d1', 'deploy-bot', 300), source: commit('aa11aa11', 'Ada Lovelace', 900, 'cart: totals') }),
  env('production-us', { version: '1.42.0-368', build: 368, source_commit: 'aa11', changed: commit('d2d2d2d2', 'deploy-bot', 290), source: commit('aa11aa11', LONG, 900, 'cart: totals') }),
  env('staging', { version: '1.43.0-370', build: 370, source_commit: 'bb22', changed: commit('d3d3d3d3', 'deploy-bot', 30), source: commit('bb22bb22', 'Grace Hopper', 60, 'login: retry') }),
  // No source commit in the cache: By falls back to the deploy commit's author.
  env('staging-2', { version: '1.43.0-370', build: 370, changed: commit('d4d4d4d4', 'Linus Deploy', 25) }),
  env('staging-3', { error: 'values.yaml has no image.tag on staging-3' }),
];
const ENVS = { job: JOB, link: LINK, rows: ROWS, read_at: ago(0) };

// Twelve refs, newest first as the daemon sends them; the undated one last.
const ref = (name: string, kind: 'branch' | 'tag', commit: string, min?: number) => ({ name, kind, commit, ...(min == null ? {} : { date: ago(min) }) });
const REFS = [
  ref('release/2026.12.2', 'branch', 'bb22bb22ffff', 60),
  ref('hotfix/HF-1234-login-redirect-loop-on-expired-session', 'branch', 'cc33', 180),
  ref('v1.42.0', 'tag', 'aa11aa11eeee', 900),
  ref('release-2026.12.1', 'branch', 'aa11aa11eeee', 1000),
  ref('hf_2026_12_03', 'branch', 'dd44', 60 * 24 * 7),
  ref('v1.41.3', 'tag', 'ee55', 60 * 24 * 9),
  ref('rel/1.41', 'branch', 'ff66', 60 * 24 * 12),
  ref('Release_2026_11', 'branch', '1177', 60 * 24 * 20),
  ref('v1.40.0-hf.2', 'tag', '2288', 60 * 24 * 30),
  ref('hotfix-1.39.1', 'branch', '3399', 60 * 24 * 45),
  ref('releases/2026-q3', 'branch', '44aa', 60 * 24 * 90),
  ref('release-legacy', 'branch', '55bb'),
];
const ANSWERED: Record<number, unknown[]> = {
  368: [{ stage: 'Approve production', outcome: 'approved', by: APPROVER, at_ms: NOW - 310 * 60_000 }],
  370: [],
};

/** What the stand-in holds; `delay` holds back the environments read. */
interface World { delay: number; envReads: number }

async function standIn(page: Page): Promise<World> {
  const w: World = { delay: 0, envReads: 0 };
  await page.route('**/api/v1/jenkins/**', async (route: Route) => {
    const url = new URL(route.request().url());
    const p = url.pathname.replace(/^.*\/api\/v1/, '');
    const qp = (k: string) => url.searchParams.get(k);
    if (p === '/jenkins/controllers') return route.fulfill({ json: [CTL] });
    const rest = p.replace('/jenkins/controllers/c1/', '');
    if (rest === 'jobs') return route.fulfill({ json: qp('folder') ? [] : [{ name: JOB, full_name: JOB, kind: 'pipeline', class: 'pipeline', last_build: sum(370) }] });
    if (rest === 'status') return route.fulfill({ json: { queue: [], agents: { busy_executors: 0, total_executors: 1, agents: [] } } });
    if (rest === 'job') return route.fulfill({ json: { builds: [sum(370), sum(368)], parameters: [], can_build: true } });
    if (rest === 'build') {
      const n = Number(qp('number'));
      return route.fulfill({ json: { detail: { ...sum(n), display_name: '#' + n, estimated_duration_ms: 60_000, causes: [], parameters: [], changes: [], artifacts: [] }, stages: { source: 'graph_view', stages: [] }, tests: null } });
    }
    if (rest === 'env-config') return route.fulfill({ json: { presets: null, links: { [JOB]: { deploy_name: 'svc', source_repo: LINK.source_repo } } } });
    if (rest === 'environments') {
      w.envReads++;
      if (w.delay) await new Promise((ok) => setTimeout(ok, w.delay));
      return route.fulfill({ json: { ...ENVS, read_at: new Date().toISOString() } });
    }
    if (rest === 'environments/sources') {
      return route.fulfill({ json: { repo: LINK.source_repo, filter: qp('filter') ?? '', refs: REFS, truncated: false, commits: {} } });
    }
    if (rest === 'input/answered') return route.fulfill({ json: ANSWERED[Number(qp('number'))] ?? [] });
    return route.fulfill({ status: 404, json: { message: 'not in the stand-in: ' + rest } });
  });
  await page.addInitScript(() => {
    localStorage.setItem('otto.lastSelection.jenkins.controller', 'c1');
    localStorage.setItem('otto.lastSelection.ci.connection', 'c1');
  });
  return w;
}

async function shot(page: Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  await page.screenshot({ path: join(SHOTS, name + '.png'), animations: 'disabled', fullPage: true });
}

async function openEnvs(page: Page): Promise<void> {
  await openPage(page, 'ci');
  await page.getByTestId('jk-job-' + JOB).locator('[data-side-row]').click();
  await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '370', { timeout: 20_000 });
  await page.getByRole('tab', { name: /Environments/ }).click();
}

const row = (page: Page, name: string) => page.getByTestId('jk-env-tab').locator(`[data-env="${name}"]`);

/** Nothing in the tab scrolls sideways. */
async function noSideScroll(page: Page): Promise<void> {
  const over = await page.getByTestId('jk-env-tab').evaluate((el) => el.scrollWidth - el.clientWidth);
  expect(over).toBeLessThanOrEqual(1);
}

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
});

test('By names whose change each row deploys and who approved it; the refs are newest first with their time', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await standIn(page);
  await openEnvs(page);
  await expect(row(page, 'production-eu')).toBeVisible({ timeout: 20_000 });

  const by = (name: string) => row(page, name).getByTestId('jk-env-by');
  await expect(by('production-eu')).toContainText('Ada Lovelace');
  await expect(by('production-eu').getByTestId('jk-env-approved')).toHaveText('approved by ' + APPROVER);
  await expect(by('production-us').getByTestId('jk-env-approved')).toHaveText('approved by ' + APPROVER);
  await expect(by('staging')).toHaveText('Grace Hopper');
  await expect(by('staging-2')).toHaveText('Linus Deploy');
  for (const n of ['staging', 'staging-2', 'staging-3']) await expect(by(n).getByTestId('jk-env-approved')).toHaveCount(0);
  await expect(row(page, 'staging-3')).toContainText('values.yaml has no image.tag');
  // The long name ellipsises, its tooltip names the source commit.
  const long = by('production-us').locator('span').first();
  await expect(long).toHaveAttribute('title', new RegExp('^Source commit aa11aa1 · cart: totals\\n' + LONG));
  expect(await long.evaluate((el) => el.scrollWidth > el.clientWidth && getComputedStyle(el).textOverflow === 'ellipsis')).toBe(true);

  // The source card: twelve refs as the daemon ordered them, each with its time; the undated one has none.
  const refs = page.getByTestId('jk-env-sources').locator('.ref');
  await expect(refs.first()).toContainText('release/2026.12.2');
  const when = (i: number) => refs.nth(i).locator('time');
  await expect(when(0)).toHaveText(/ago/);
  // Each dated ref is no newer than the one above it.
  const at = await refs.locator('time').evaluateAll((ts) => ts.map((t) => Date.parse(t.getAttribute('datetime')!)));
  expect(at.length).toBeGreaterThanOrEqual(9);
  expect(at).toEqual([...at].sort((a, b) => b - a));
  await expect(refs.nth(2)).toContainText('production-eu');
  await expect(refs.nth(0)).toContainText('staging');
  await shot(page, 'desktop-1440-light');
  await page.emulateMedia({ colorScheme: 'dark' });
  await shot(page, 'desktop-1440-dark');
  await page.emulateMedia({ colorScheme: 'light' });
  await noSideScroll(page);
  // The undated ref, last: no time.
  await page.getByTestId('jk-env-sources').locator('.vlist').evaluate((el) => el.scrollTo(0, el.scrollHeight));
  const last = refs.filter({ hasText: 'release-legacy' });
  await expect(last).toBeVisible();
  await expect(last.locator('time')).toHaveCount(0);

  await page.setViewportSize({ width: 1100, height: 800 });
  await expect(by('production-us').getByTestId('jk-env-approved')).toBeVisible();
  await noSideScroll(page);
  await shot(page, 'desktop-1100-light');
});

test('a reopen paints the kept rows at once, says refreshing, then lands the new read', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const w = await standIn(page);
  await openEnvs(page);
  await expect(row(page, 'staging')).toBeVisible({ timeout: 20_000 });
  const first = w.envReads;
  // A reload drops the memory; the read kept on disk shows while the next one is held back.
  w.delay = 6_000;
  await page.reload();
  await page.getByTestId('jk-job-' + JOB).locator('[data-side-row]').click();
  await page.getByRole('tab', { name: /Environments/ }).click();
  await expect(row(page, 'production-eu')).toBeVisible({ timeout: 3_000 });
  // "read now · refreshing…": the kept read is seconds old here.
  await expect(page.getByTestId('jk-env-read-at')).toHaveText(/^read \S.* · refreshing…$/);
  expect(w.envReads).toBe(first + 1);
  await shot(page, 'desktop-1440-light-refreshing');
  await expect(page.getByTestId('jk-env-read-at')).not.toContainText('refreshing', { timeout: 15_000 });
});

test('phone: stacked rows, By readable, nothing scrolls sideways', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await standIn(page);
  await openPage(page, 'ci');
  await page.getByTestId('jk-job-' + JOB).locator('[data-side-row]').click();
  await page.getByRole('tab', { name: /Environments/ }).click();
  await expect(row(page, 'production-eu')).toBeVisible({ timeout: 20_000 });
  await expect(row(page, 'production-eu').getByTestId('jk-env-approved')).toHaveText('approved by ' + APPROVER);
  await noSideScroll(page);
  const by = await row(page, 'production-us').getByTestId('jk-env-by').boundingBox();
  expect(by!.height).toBeGreaterThan(10);
  await shot(page, 'phone-light');
});
