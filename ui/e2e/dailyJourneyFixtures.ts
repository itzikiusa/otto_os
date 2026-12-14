import { expect, type Page } from '@playwright/test';
import { fakeLog } from './jenkins-log-fixture';
import { apiCtx, seedWorkspace } from './seed';
import { ITEMS, mockThread, TURNS } from './threadsReadingFixture';
import { report } from './securityReviewFixture';

export const sha = '5'.repeat(40);
export const draft = 'Keep this unsent note with the selected thread.';
const id = 'review-local';
const project = 'sample-local';
const repo = 'menu-local';

// Reuse an existing synthetic saved record. The browser can read it, never
// import, scan, create a project, or contact an external destination.
const sample = report(1).runs[0].results[0];
export const savedTitle = sample.message.text;

export async function dailyFixture(page: Page, journey: string) {
  const { ctx, base } = await apiCtx();
  const w = await seedWorkspace(ctx, base, 'Daily journeys');
  const root: string = (await (await ctx.get(base + '/api/v1/workspaces')).json()).find((x: { id: string }) => x.id === w).root_path;
  await ctx.dispose();
  const writes: string[] = [];
  const localSaves: string[] = [];
  page.on('request', req => {
    if (req.method() === 'PUT' && req.url().endsWith('/runtime-sessions/' + id + '/draft')) localSaves.push('Thread draft');
  });
  const destinations: string[] = [];
  const transitions: string[] = [];
  page.on('framenavigated', f => {
    if (f === page.mainFrame()) {
      const destination = new URL(f.url()).hash.split('/')[1];
      if (destination && destination !== transitions.at(-1)) transitions.push(destination);
    }
  });
  await page.addInitScript(({ w, project }) => {
    Object.assign(localStorage, {
      otto_workspace: w, otto_bar_pref: 'hidden', otto_firstrun_dismissed: '1', otto_rail_expanded: '1',
      otto_git_auto_fetch: JSON.stringify({ enabled: false }),
      'otto.ide.agentOpen': '0', 'otto.ide.activeProjectId.v1': project,
    });
  }, { w, project });

  const now = new Date().toISOString();
  const build = { number: 5, result: 'FAILURE', building: false, timestamp: Date.now() - 10000, duration_ms: 7000 };
  const controller = { id: 'local', workspace_id: w, name: 'Kitchen CI', url: 'https://ci.example.invalid/',
    environment: 'dev', allow_private: false, created_at: now, updated_at: now };
  const log = fakeLog(['Compile'], 'Compile', 'build #5');
  const engine = { version: 'fixture', checked_at: now, updated_at: now };
  const scan = { id: 'record', created_at: now, started_at: now, finished_at: now, status: 'completed', trigger: 'manual',
    engine, metrics: { wall_ms: 10, peak_cpu_percent: 1, peak_rss_bytes: 100 }, count: 1, engines: [], scanned_roots: [root], skipped: [] };
  const item = { fingerprint: 'saved-item', title: savedTitle, rule: sample.ruleId, path: sample.locations[0].physicalLocation.artifactLocation.uri,
    root, line: 1, end_line: 1, engine: 'opengrep', check: 'sast', relevance: 'applicable', severity: 'high',
    description: savedTitle, cve_ids: [], cwe_ids: [] };
  const findings = journey === 'draft-pair'
    ? [item, { ...item, fingerprint: 'another-item', title: 'Other saved example', rule: 'OTHER', path: 'another.txt' }]
    : [item];
  scan.count = findings.length;
  const overview = { scans: [scan], settings: { checks: ['sast'], excludes: [], excluded_roots: [], root_excludes: {} },
    engine, opengrep: engine, roots: [root], schedule: null, baseline: null };
  const saved = { scan, findings, finding_count: findings.length, annotations: { existing: [], baseline: [], suppressions: {} } };
  let outage = journey === 'retry';
  let unavailable = journey === 'recovery';
  const history = [6, 5].map(n => ({
    sha: String(n).repeat(40), short_sha: String(n).repeat(7), author: 'Demo', date: now,
    subject: 'Publish edition ' + n, parents: n === 6 ? [sha] : [], refs: n === 6 ? ['main'] : [],
  }));
  const refs = { local: [{ name: 'main', sha: history[0].sha, is_current: true, remote: false, upstream: null }], remote: [], tags: [] };
  const status = { branch: 'main', upstream: null, ahead: 0, behind: 0, changes: [] };
  await page.route('**/*', async r => {
    const req = r.request();
    const url = new URL(req.url());
    if (!['localhost', '127.0.0.1'].includes(url.hostname)) return r.abort();
    const path = url.pathname.replace(/^\/api\/v1/, '');
    const json = (data: unknown, status = 200) => r.fulfill({ status, json: data });
    if (req.method() !== 'GET' && req.method() !== 'OPTIONS' &&
      /^\/(jenkins|repos|git|ide\/projects|issue|runtime-sessions|sessions)(\/|$)/.test(path)) {
      writes.push(req.method() + ' ' + path);
      return json({}, 405);
    }
    if (path === '/ide/projects') return json({ projects: [{ id: project, name: 'Saved samples', primary_root: root, folders: [root], pinned: true }] });
    const sec = '/ide/projects/' + project + '/security';
    if (path === sec) return json(overview);
    if (path === sec + '/scans/record') return json(saved);
    if (path === sec + '/dast') return json({ confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } });
    if (path === sec + '/edge') return json({ providers: [], supported: [] });
    if (path.startsWith(sec + '/')) return json([]);
    if (path.startsWith('/issue/')) return json([]);
    if (path === '/workspaces/' + w + '/repos' || path === '/git/repos') return json([{ id: repo, name: 'Menu', path: root, workspace_id: w }]);
    if (path.startsWith('/repos/')) {
      if (path.endsWith('/log')) return json(history);
      if (path.endsWith('/refs')) return json(refs);
      if (path.endsWith('/status')) return json(status);
      if (path.endsWith('/overview')) return json({ refs, status, stashes: [], worktrees: [], submodules: [] });
      const commit = history.find(c => path.endsWith('/commits/' + c.sha));
      if (commit) return json({ ...commit, author_name: 'Demo', author_email: '', author_date: now,
        body: '', committer_name: 'Demo', committer_email: '', committer_date: now });
      if (path.endsWith('/diff')) {
        const target = url.searchParams.get('target') ?? '';
        destinations.push(target);
        if (target !== 'commit:' + sha) return json({ total_added: 0, total_deleted: 0, files: [] });
        if (unavailable) {
          unavailable = false;
          return json({ message: 'Temporary diff read failure' }, 503);
        }
        return json({ total_added: 1, total_deleted: 0, files: [{ path: 'menu.txt', is_binary: false, added: 1, deleted: 0, status: 'added',
          hunks: [{ header: '@@ -0,0 +1 @@', lines: [{ origin: 'add', content: 'Edition 5', new_line: 1, old_line: null }] }] }] });
      }
      return json([]);
    }
    // Allow a test to hold a local module response while a route is loading.
    if (!path.startsWith('/jenkins/')) return r.fallback();
    const p = path.replace('/jenkins/controllers/local', '');
    if (path.endsWith('/controllers')) return json([controller]);
    if (path.endsWith('/pins')) return json([]);
    if (!p) return json(controller);
    if (p === '/jobs') return json([{ name: 'Menu', full_name: 'Menu', kind: 'pipeline', class: 'pipeline', last_build: build }]);
    if (p === '/job') return json({ builds: [build], parameters: [], can_build: true });
    if (p === '/status') return json({ queue: [], agents: { busy_executors: 0, total_executors: 2, agents: [] } });
    if (outage && p === '/build' && url.searchParams.get('fresh') === '1' && url.searchParams.get('mode') === 'header') {
      outage = false;
      return json({ message: 'Temporary build read failure' }, 503);
    }
    if (p === '/build') return json({
      detail: { ...build, display_name: '#5', estimated_duration_ms: 30000, parameters: [], causes: [],
        branch: 'refs/remotes/origin/main', revision: sha, changes: [], artifacts: [] },
      stages: { source: 'graph_view', stages: [{ id: '5', name: 'Compile', status: 'failed', start_ms: 0, duration_ms: 800, children: [] }] },
    });
    if (p === '/log/outline') return json({ ...log.outline, job: 'Menu', number: 5 });
    if (p === '/log/blocks') {
      const blocks = log.blocks.filter(b => b.stage === Number(url.searchParams.get('stage')));
      return json({ stage: Number(url.searchParams.get('stage')), blocks, total: blocks.length, offset: 0 });
    }
    if (p === '/log/block') return json({ block: log.blocks[0], formatted: true, parts: [{ kind: 'plain', lines: log.blocks[0].lines }] });
    if (p === '/log/lines') {
      const from = Number(url.searchParams.get('from'));
      return json({ from, lines: log.lines.slice(from, from + 500).map(text => ({ text })), total: log.lines.length, complete: true });
    }
    return json({}, 404);
  });
  const composer = page.getByTestId('runtime-thread-' + id).getByTestId('runtime-composer');
  if (journey === 'return') {
    await mockThread(page, w, id, ITEMS, TURNS, root);
    await page.goto('/#/threads/' + id);
    await composer.fill(draft);
    await expect(composer).toHaveValue(draft);
  } else if (journey === 'build' || journey === 'retry' || journey === 'recovery') {
    await page.goto('/#/ci');
    await expect(page.getByTestId('jk-build')).toHaveAttribute('data-number', '5');
    await expect(page.getByTestId('jk-loglist')).toContainText('ERROR: script returned exit code 2');
  } else {
    await page.goto('/#/ide');
    const picker = page.getByTestId('ide-target-switcher');
    await expect(page.getByTestId('ide-project-tree')).toBeVisible();
    if (!(await picker.textContent())?.includes('Saved samples')) {
      await picker.click();
      await page.getByTestId('ide-named-project-option').filter({ hasText: 'Saved samples' }).first().click();
    }
    await expect(picker).toContainText('Saved samples');
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(page.getByText(savedTitle, { exact: true }).first()).toBeVisible();
  }
  return { writes, localSaves, destinations, transitions, composer, overview, saved };
}
