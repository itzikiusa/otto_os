import { test } from 'node:test';
import assert from 'node:assert/strict';
import { failingSchedules, scheduleCopy } from '../src/modules/insights/scheduleStatus.ts';
import { createInsightsDerivations, statText, summarizeActions } from '../src/modules/insights/insightsListHelpers.ts';
import { pluginFrameAction } from '../src/modules/plugins/pluginFrame.ts';
import { computeRegression, evalStatus, runSignature } from '../src/modules/skills-eval/runDetailHelpers.ts';
import type { InsightReport, InsightsConfig, SkillEval } from '../src/lib/api/types';

test('insights schedule status ignores no_activity and flags failing schedules', () => {
  const cfg: InsightsConfig = {
    daily: true,
    weekly: true,
    monthly: false,
    provider: 'claude',
    model: 'sonnet',
    schedule_status: {
      daily: {
        period: '2026-12-02',
        attempts: 1,
        last_error: 'no sessions in window',
        gave_up: true,
        at: '2026-12-02T01:00:00Z',
        no_activity: true,
      } as NonNullable<InsightsConfig['schedule_status']>['daily'] & { no_activity: boolean },
      weekly: {
        period: '2026-W48',
        attempts: 2,
        last_error: 'rate limit',
        gave_up: false,
        at: '2026-12-02T02:00:00Z',
      },
    },
  };
  const failures = failingSchedules(cfg);
  assert.equal(failures.length, 1);
  assert.equal(failures[0].cadence, 'weekly');
  assert.equal(failures[0].error, 'rate limit');

  const copy = scheduleCopy(cfg);
  assert.equal(copy.failing, true);
  assert.match(copy.text, /weekly.*rate limit/i);
});

test('insights derivations memoize unchanged reports and invalidate on summary text change', () => {
  const deriv = createInsightsDerivations();
  const baseReport: InsightReport = {
    kind: 'daily',
    period_start: '2026-12-01',
    period_end: '2026-12-01',
    html_path: '/tmp/daily.html',
    summary: '# Daily\n\n- Sessions: 4\n',
    created_at: '2026-12-01T10:00:00Z',
  };

  const fullMd = new Map<string, string>();
  const p1 = deriv.deriveParsed([baseReport], fullMd);
  const p2 = deriv.deriveParsed([{ ...baseReport }], fullMd);
  const key = 'daily:20261201_20261201';
  assert.strictEqual(p1.get(key), p2.get(key));

  fullMd.set(key, '# Daily Updated\n\n- Sessions: 9\n');
  const p3 = deriv.deriveParsed([baseReport], fullMd);
  assert.notStrictEqual(p3.get(key), p1.get(key));
  assert.equal(statText('sessions', 1), '1 session');
  assert.equal(statText('toolErrors', 3), '3 errors');
  assert.deepEqual(summarizeActions(p3.get(key), new Map()), { total: 0, regressed: 0, improved: 0, fresh: 0 });
});

test('pluginFrameAction accepts otto:ready only from expected frame and origin', () => {
  const frameWin = { id: 'plugin-frame' };
  assert.deepEqual(
    pluginFrameAction(
      { source: frameWin, origin: 'http://127.0.0.1:7700', data: { type: 'otto:ready' } },
      frameWin,
      'http://127.0.0.1:7700',
    ),
    { kind: 'ready' },
  );
  assert.equal(
    pluginFrameAction(
      { source: frameWin, origin: 'https://evil.example', data: { type: 'otto:ready' } },
      frameWin,
      'http://127.0.0.1:7700',
    ),
    null,
  );
});

test('runDetailHelpers detect runSignature changes and iteration regression', () => {
  assert.equal(evalStatus('validating').label, 'Validating');
  const makeEval = (score1: number): SkillEval => ({
    id: 'eval-1',
    workspace_id: 'ws-1',
    source_skill: 'demo',
    task: 'test',
    impl_cli: 'claude',
    target_iterations: 2,
    status: 'done',
    best_iteration: 1,
    best_score: score1,
    summary: 'done',
    error: '',
    created_at: '2026-12-01T00:00:00Z',
    iterations: [
      {
        id: 'it-0',
        eval_id: 'eval-1',
        iter: 0,
        skill_name: 'demo',
        skill_before: 'before',
        skill_after: 'after0',
        impl_provider: 'claude',
        impl_summary: 'sum0',
        status: 'done',
        note: '',
        score: 60,
        agents: [{ validation: 'lint', name: 'lint', provider: 'claude', model: '', status: 'done', note: '', passed: false, score: 60, findings: [{ issue: 'missing test', severity: 'warn', suggestion: '' }] }],
        improvement_summary: '',
        skill_diff: '',
        created_at: '2026-12-01T00:01:00Z',
      },
      {
        id: 'it-1',
        eval_id: 'eval-1',
        iter: 1,
        skill_name: 'demo',
        skill_before: 'before',
        skill_after: 'after1',
        impl_provider: 'claude',
        impl_summary: 'sum1',
        status: 'done',
        note: '',
        score: score1,
        agents: [{ validation: 'lint', name: 'lint', provider: 'claude', model: '', status: 'done', note: '', passed: true, score: score1, findings: [{ issue: 'edge case', severity: 'info', suggestion: '' }] }],
        improvement_summary: '',
        skill_diff: 'diff',
        created_at: '2026-12-01T00:03:00Z',
      },
    ],
  });

  const a = makeEval(85);
  const b = makeEval(90);
  assert.notEqual(runSignature(a), runSignature(b));
  assert.deepEqual(computeRegression(a, 1), { fixed: 1, introduced: 1 });
});
