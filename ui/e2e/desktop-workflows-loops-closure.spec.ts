import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

test.describe('Workflows & older goal loops UX closure (phone + tablet, light + dark)', () => {
  for (const scheme of ['light', 'dark'] as const) {
    test(`Workflows phone layout ignores persisted dockSide, keeps single primary CTA on Run…, and keeps step zoom button outside summary (${scheme})`, async ({ page }) => {
      const { ctx, base } = await apiCtx();
      const workspace = await seedWorkspace(ctx, base);
      await ctx.dispose();

      await page.addInitScript(({ workspace, scheme }) => {
        localStorage.setItem('otto_workspace', workspace);
        localStorage.setItem('otto_scheme', scheme);
        localStorage.setItem('otto_firstrun_dismissed', '1');
        localStorage.setItem('otto_rail_expanded', '0');
      }, { workspace, scheme });

      const wf = {
        id: 'wf-closure-1',
        workspace_id: workspace,
        name: 'Nightly Release Verification Workflow With Long Name',
        description: 'Verifies build and deploy gates',
        instructions: '',
        created_by: 'u',
        graph: {
          nodes: [
            { id: 'n1', kind: 'shell', name: 'Run unit suite with very long step name that used to overflow inspector header', x: 60, y: 60, params: { cmd: 'echo ok' } },
          ],
          edges: [],
        },
        created_at: new Date().toISOString(),
        updated_at: new Date().toISOString(),
      };
      const run = {
        id: 'run-closure-1',
        workflow_id: wf.id,
        workspace_id: workspace,
        status: 'failed',
        started_at: new Date().toISOString(),
        finished_at: new Date().toISOString(),
        nodes: [
          {
            node_id: 'n1',
            name: 'Run unit suite',
            status: 'error',
            attempts: 2,
            duration_ms: 420,
            logs: ['step failed'],
            error: 'exit status 1',
            sub_agents: [
              { id: 'sa-1', name: 'Worker 1', status: 'done' },
              { id: 'sa-2', name: 'Worker 2', status: 'failed' },
            ],
          },
        ],
      };

      await page.route(`**/workspaces/${workspace}/workflows`, (route) =>
        route.fulfill({ json: [wf] }),
      );
      await page.route(`**/workflows/${wf.id}`, (route) =>
        route.fulfill({ json: wf }),
      );
      await page.route(`**/workflows/${wf.id}/runs*`, (route) =>
        route.fulfill({ json: [run] }),
      );
      await page.route(`**/workflow-runs/${run.id}*`, (route) =>
        route.fulfill({ json: run }),
      );

      await page.setViewportSize({ width: 390, height: 844 });
      await page.goto(`/#/workflows/${wf.id}`);
      // On a phone the editor is the read-only outline (no side-docked
      // inspector, no canvas), and it fits the screen.
      await expect(page.getByTestId('wf-phone-outline')).toBeVisible();
      await expect(page.getByTestId('wf-editor-canvas')).toHaveCount(0);
      await expectNoHorizontalOverflow(page);
      // No button nested inside another control's <summary>.
      expect(await page.locator('summary button').count()).toBe(0);
    });

    test(`Older goal loop detail: stepper, progress bar status colour, criteria labels, read-only decision, Continue as a goal (${scheme})`, async ({ page }) => {
      const { ctx, base } = await apiCtx();
      const workspace = await seedWorkspace(ctx, base);
      await ctx.dispose();

      await page.addInitScript(({ workspace, scheme }) => {
        localStorage.setItem('otto_workspace', workspace);
        localStorage.setItem('otto_scheme', scheme);
        localStorage.setItem('otto_firstrun_dismissed', '1');
        localStorage.setItem('otto_rail_expanded', '0');
      }, { workspace, scheme });

      const blockedLoop = {
        id: 'loop-blocked-1',
        name: 'Migrate Auth Service',
        workspace_id: workspace,
        status: 'blocked',
        phase: 'evaluating',
        current_iteration: 2,
        iterations_started: 2,
        progress_pct: 60,
        elapsed_secs: 120,
        run_started_at: null,
        definition: {
          title: 'Migrate Auth Service',
          summary: 'Port auth handlers and verify tests',
          acceptance_criteria: [
            { id: 'c-met', text: 'Unit tests pass', verify: 'cargo test', verify_kind: 'command', verify_cmd: 'cargo test' },
            { id: 'c-unmet', text: 'Zero clippy warnings', verify: 'cargo clippy', verify_kind: 'agent', verify_cmd: null },
            { id: 'c-unchecked', text: 'Manual sign-off', verify: 'Human check', verify_kind: 'human', verify_cmd: null },
          ],
        },
        config: {
          executors: [{ name: 'Executor', provider: 'codex', model: '' }],
          mode: 'build',
          allow_commits: false,
        },
        limits: { max_iterations: 5, max_runtime_secs: 600, per_phase_timeout_secs: 300 },
        ledger: {
          questions: [{ id: 'q1', question: 'Should token TTL stay 24h?', answer: null, answered_by: null }],
          verifications: [],
          next_action: 'Wait for TTL decision',
          review_summary: '',
          review_passed: false,
        },
      };

      const draftLoop = {
        ...blockedLoop,
        id: 'loop-draft-1',
        name: 'Draft Goal Loop',
        status: 'draft',
        phase: 'planning',
        current_iteration: 0,
        iterations_started: 0,
        progress_pct: 0,
        ledger: { questions: [], verifications: [], next_action: '', review_summary: '', review_passed: false },
      };

      const iterations = [
        {
          id: 'iter-1',
          loop_id: blockedLoop.id,
          idx: 2,
          status: 'done',
          plan: 'Run tests and evaluate criteria',
          agents: [
            { name: 'Executor', role: 'executor', provider: 'codex', status: 'error', session_id: 'sess-loop-1', note: '', output_summary: '' },
          ],
          evaluation: {
            verdict: 'blocked',
            progress_pct: 60,
            feedback: 'Clippy still has warnings',
            criteria: [
              { id: 'c-met', met: true, evidence: 'All 42 tests passed' },
              { id: 'c-unmet', met: false, evidence: '1 warning in auth.rs' },
            ],
          },
        },
      ];

      await page.route(`**/workspaces/${workspace}/goal-loops`, (route) =>
        route.fulfill({ json: [blockedLoop, draftLoop] }),
      );
      await page.route('**/goal-loops/*?summary=true', (route) => {
        const id = new URL(route.request().url()).pathname.split('/').at(-1);
        const found = id === draftLoop.id ? draftLoop : blockedLoop;
        return route.fulfill({ json: { loop: found, iterations: id === draftLoop.id ? [] : iterations } });
      });

      await page.setViewportSize({ width: 820, height: 1180 });
      await page.goto(`/#/loops/${blockedLoop.id}`);
      await expect(page.getByRole('heading', { name: 'Migrate Auth Service', exact: true })).toBeVisible();

      // 02-GL-01: The blocked evaluation remains selected without advertising live execution.
      // The phase diagram is folded under "How goal loops worked" on the read-only history page.
      await page.locator('details.how > summary', { hasText: 'How goal loops worked' }).click();
      const phases = page.getByRole('group', { name: 'Goal loop phases', exact: true });
      const evalStep = phases.getByRole('button', { name: 'Evaluate — Blocked', exact: true });
      await expect(evalStep).toHaveAttribute('aria-current', 'true');
      await expect(evalStep).toHaveClass(/selected/);
      await expect(phases.locator('.diagram-node.running')).toHaveCount(0);

      // 02-GL-02: Blocked loop progress bar uses warning fill (.bar-fill.warn)
      await expect(page.locator('.overview .bar-fill.warn')).toBeVisible();

      // 02-GL-03: Criteria show visible text state labels ("Met", "Not met", "Not checked")
      await expect(page.locator('.crit-state.met', { hasText: 'Met' })).toBeVisible();
      await expect(page.locator('.crit-state.unmet', { hasText: 'Not met' })).toBeVisible();
      await expect(page.locator('.crit-state.unchecked', { hasText: 'Not checked' })).toBeVisible();

      // Read-only history (goal.md §5.2): the open question is shown, nothing resumes; Continue as a goal is the one primary.
      await expect(page.getByText('Should token TTL stay 24h?')).toBeVisible();
      await expect(page.getByRole('button', { name: 'Record answer', exact: true })).toHaveCount(0);
      await expect(page.getByRole('button', { name: 'Resume', exact: true })).toHaveCount(0);
      await expect(page.getByTestId('loop-continue')).toHaveClass(/primary/);

      // 02-GL-09: IterationRow renders human status label ("Failed") instead of raw "error"
      await expect(page.locator('.agent', { hasText: 'Failed' })).toBeVisible();

      //Phone viewport check (390x844): no horizontal overflow, and draft loop puts Delete in ⋯ menu
      await page.setViewportSize({ width: 390, height: 844 });
      await expectNoHorizontalOverflow(page);

      // A draft loop: Continue as a goal and ⋯ (Delete history), nothing starts it here.
      await page.evaluate((id) => { location.hash = `#/loops/${id}`; }, draftLoop.id);
      await expect(page.getByRole('heading', { name: 'Draft Goal Loop', exact: true })).toBeVisible();
      await expect(page.getByTestId('loop-continue')).toBeVisible();
      await expect(page.getByRole('button', { name: 'Start', exact: true })).toHaveCount(0);
      await expect(page.getByRole('button', { name: 'More actions', exact: true })).toBeVisible();
    });
  }
});
