import { test, expect, type APIResponse, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { FactoryItemDetail, FlowPreset } from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';
import { apiCtx } from './seed';

// A finding a person accepts as a known issue, against the REAL daemon and
// engine (only the agents are the fakes): Review, Result and the pull request
// say it is accepted; nothing is fixed, and nothing is sent.
const SHOTS = process.env.OTTO_E2E_SHOTS;
const shot = async (page: Page, name: string): Promise<void> => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: 'disabled' });
};
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const json = async (r: APIResponse): Promise<any> => { expect(r.ok(), await r.text()).toBe(true); return r.json(); };

test('a finding accepted as a known issue reads so in Review, the Result and the pull request', async ({ page }) => {
  test.setTimeout(240_000);
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-factory-known-')));
  const dir = join(root, 'app');
  mkdirSync(dir);
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { stdio: 'ignore' });
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  writeFileSync(join(dir, 'README.md'), '# app\n');
  writeFileSync(join(dir, '.gitignore'), '.fake-claude/\n');
  git('add', '-A');
  git('commit', '-qm', 'init');
  // Reads as a GitHub repository, but no transfer can leave this Mac.
  git('remote', 'add', 'origin', 'https://github.com/otto-e2e/app.git');
  git('config', 'http.proxy', 'http://127.0.0.1:9');
  git('update-ref', 'refs/remotes/origin/main', 'main');

  const { ctx, base } = await apiCtx();
  const api = `${base}/api/v1`;
  const ws = (await json(await ctx.post(`${api}/workspaces`, { data: { name: 'Known issues', root_path: root } }))).id as string;
  const repo = (await json(await ctx.post(`${api}/workspaces/${ws}/repos`, { data: { path: dir, name: 'app' } }))).id as string;
  // Nothing is ever sent with it: the test stops at the preview.
  await json(await ctx.post(`${api}/git/accounts`, { data: { provider: 'github', label: 'e2e', username: 'e2e-user', token: 'ghp_e2e_fake' } }));
  const presets = `${api}/thread-flows/presets`;
  const flows = (await json(await ctx.get(`${presets}?workspace_id=${ws}`))).presets as FlowPreset[];
  const feat = flows.find((p) => p.id === 'feature-implementation')!;
  const skeptic = flows.flatMap((p) => p.config.steps).find((s) => s.key === 'verify_findings')!;
  const claude = { provider: 'claude', model: null, effort: null };
  // One reply serves every step: each reads its own part of the report. With
  // the skeptic step off a reported finding stands, and with no fix round it asks.
  const reply = {
    goal: 'Say hello', summary: 'The README says hello.', checklist: [{ title: 'The README says hello', kind: 'command', command: 'grep -q hello README.md' }],
    tasks: [{ title: 'Say hello', description: 'One line in the README.', owned_files: ['README.md'], checks: [0] }],
    findings: [{ title: 'The greeting has no name', severity: 'major', file_path: 'README.md', line_start: 1, line_end: 1, claim: 'It greets nobody in particular.', evidence: 'README.md:1', suggestion: 'Add a name.' }],
  };
  const flow = await json(await ctx.post(presets, { data: { workspace_id: ws, name: 'Build and review', category: 'feature', config: {
    ...feat.config, max_ram_percent: 100, min_free_disk_gb: 0, review_lenses: ['correctness'], require_build_gate_before_review: false,
    steps: feat.config.steps.filter((s) => ['task_list', 'implement', 'review', 'final_summary'].includes(s.key)).flatMap((s) => [...(s.key === 'review' ? [{ ...skeptic, enabled: false }] : []), { ...s, enabled: true }]),
    roles: Object.fromEntries(Object.keys(feat.config.roles).map((k) => [k, claude])),
    instructions: `Local test only.\nOTTO_FAKE: write README.md hello\nOTTO_FAKE: reply ${JSON.stringify(reply)}`,
  } } }));
  const item = async (): Promise<FactoryItemDetail> => json(await ctx.get(`${api}/factory/items/${id}`));
  const id = (await json(await ctx.post(`${api}/workspaces/${ws}/factory/items`, { data: { request: 'Say hello', repo_id: repo, flow_id: flow.id, autonomy: 'ask_before_ship', config: { review_fix_iterations: 0, planner_picks_repos: false } } }))).id as string;
  await page.addInitScript((w) => { localStorage.setItem('otto_workspace', w as string); localStorage.setItem('otto_firstrun_dismissed', '1'); }, ws);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(String(e)));

  await page.goto(`/#/factory/${id}`);
  const accept = page.getByRole('button', { name: 'Accept as known issue' });
  await expect(accept).toBeVisible({ timeout: 120_000 });
  // Both answers say what they do before one is given.
  const card = page.getByTestId('gate-card');
  await expect(card).toContainText('Runs one more round of fixes and reviews it again');
  await expect(card).toContainText('it is listed under known issues in the result and the pull request');
  await shot(page, 'known-ask');
  await accept.click();
  await expect.poll(async () => (await item()).gates.find((g) => g.status === 'open')?.kind ?? null, { timeout: 90_000 }).toBe('open_pr');

  await page.getByTestId('stage-row-review').click();
  const review = page.getByTestId('view-review');
  await expect(review.getByRole('heading', { name: /Accepted as a known issue/ })).toBeVisible({ timeout: 15_000 });
  await expect(review).toContainText('The greeting has no name');
  await expect(review).not.toContainText('Being fixed');
  await expect(page.getByTestId('review-rounds')).toContainText('Correctness', { ignoreCase: true });
  await shot(page, 'known-review');

  await page.getByTestId('stage-row-result').click();
  const result = page.getByTestId('result-summary');
  await expect(result).toContainText('0 fixed · 1 accepted · 0 open');
  await expect(result).toContainText('Known issues');
  await expect(result).toContainText('The greeting has no name');
  await shot(page, 'known-result');

  await page.getByTestId('stage-row-ship').click();
  await page.getByTestId('gate-action-open_pr').click();
  const sheet = page.getByTestId('pr-sheet');
  await expect(sheet.getByTestId('pr-known-issues')).toContainText('The greeting has no name', { timeout: 20_000 });
  await expect(sheet.getByLabel('Description')).toHaveValue(/The greeting has no name/);
  await shot(page, 'known-pr');
  await page.keyboard.press('Escape');

  // Finished without one: where the work is, and the commands that really bring it home.
  await page.getByTestId('gate-action-finish').click();
  const merge = page.getByTestId('ship-cmd-merge');
  await expect(merge).toContainText(`git -C ${dir} merge factory/`, { timeout: 20_000 });
  await expect(page.getByTestId('view-ship')).not.toContainText('open the pull request');
  await shot(page, 'known-finished');
  execFileSync('bash', ['-c', `${await merge.innerText()} -q`]);
  expect(execFileSync('git', ['-C', dir, 'log', '-1', '--format=%s', '--', 'README.md']).toString()).not.toContain('init');

  // Run details at phone width keeps the page's margin.
  await page.setViewportSize({ width: 390, height: 844 });
  await page.getByTestId('stage-row-run').click();
  const title = page.getByTestId('factory-run-details').getByText('Run finished.').first();
  await expect(title).toBeVisible({ timeout: 20_000 });
  expect((await title.boundingBox())!.x).toBeGreaterThanOrEqual(8);
  await expectNoHorizontalOverflow(page);
  await shot(page, 'known-run-details-phone');
  await ctx.dispose();
  expect(errors, errors.join('\n')).toEqual([]);
});
