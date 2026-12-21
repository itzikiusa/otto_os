// Evidence-backed CI failure investigation & approval-gated isolated
// reproduction / unpublished draft fix (OT-25.26):
// verifies immutable evidence packets for both GitHub Actions and Jenkins,
// redacted workflow inputs, read-only pinned-revision prompts, explicit
// approval gating, before/after test verification parsing, and the strict
// unpublished-PR invariant.
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  approvalConfirmationCopy,
  approveIsolatedRepro,
  buildIsolatedReproPrompt,
  buildReadOnlyInvestigationPrompt,
  canApproveIsolatedRepro,
  createInvestigationState,
  executeIsolatedReproApproval,
  extractSessionCommandExecutions,
  markInvestigationStarted,
  packetFromGha,
  packetFromJenkins,
  parseBeforeAfterVerification,
  recordVerification,
  redactWorkflowInputs,
  verifyWorktreeIsolation,
  type GhaDiagnoseContext,
  type JenkinsDiagnoseContextExt,
} from '../src/modules/ci/investigationModel.ts';
import type { TurnItem } from '../src/lib/api/types';

const SHA_GHA = '4e91c2a7b0f34d8c9a1e5b2f6d0c8a4b7e3f1d90';
const SHA_JENKINS = '9a0b1c2d3e4f5061728394a5b6c7d8e9f0a1b2c3';

const GHA_CTX: GhaDiagnoseContext = {
  provider: 'github_actions',
  packet_digest: 'a'.repeat(64),
  repo: 'acme/shop',
  remote: 'https://github.com/acme/shop',
  workflow_id: 4,
  workflow_name: 'CI',
  workflow_path: '.github/workflows/ci.yml',
  run_id: 103,
  run_number: 13,
  run_attempt: 2,
  event: 'workflow_dispatch',
  display_title: 'Fix checkout discount rounding',
  head_sha: SHA_GHA,
  head_branch: 'fix/rounding',
  actor: 'dev1',
  job_id: 21,
  job_name: 'test (ubuntu-latest)',
  job_status: 'completed',
  job_conclusion: 'failure',
  job_html_url: 'https://github.com/acme/shop/actions/runs/103/job/21',
  runner_labels: ['ubuntu-latest'],
  steps: [
    'Set up job: success (1.0 s)',
    'Run cargo test: failure (3.4 s)',
  ],
  failed_step: 'Run cargo test',
  failed_command: 'cargo test --package shop-cart',
  log: 'running 4 tests\ntest cart::discount_rounding ... FAILED\nassertion left == right: 1999 != 2000\n',
  log_source: 'step',
  log_lines_dropped: 12,
  annotations: [
    {
      level: 'failure',
      path: 'crates/shop-cart/src/lib.rs',
      start_line: 84,
      end_line: 84,
      title: 'Assertion failed',
      message: 'expected 2000 cents, got 1999',
    },
  ],
  annotations_truncated: false,
  workflow_excerpt: 'name: CI\non:\n  workflow_dispatch:\njobs:\n  test:\n    runs-on: ubuntu-latest\n',
  workflow_truncated: false,
  redacted: 1,
  guard: {
    mode: 'read_only',
    allow_checkout_mutation: false,
    allow_pr_publish: false,
    requires_approval_for_repro: true,
  },
};

const JENKINS_CTX: JenkinsDiagnoseContextExt = {
  provider: 'jenkins',
  packet_digest: 'b'.repeat(64),
  job: 'team/shop',
  number: 42,
  result: 'FAILURE',
  causes: ['Started by push'],
  revision: SHA_JENKINS,
  branch: 'refs/remotes/origin/main',
  remotes: ['https://github.com/acme/shop.git'],
  workflow_path: 'Jenkinsfile',
  parameters: [
    { name: 'ENV', value: 'staging' },
    { name: 'API_TOKEN', value: '(set, not shown)' },
  ],
  stages: ['Build: success (1.1 s)', 'Test: failed (4.2 s)', '  Unit: failed (3.9 s)'],
  failing_stage: 'Unit',
  failed_command: 'npm test -- --runInBand',
  log: '+ npm test -- --runInBand\nFAIL src/cart.test.ts: expected 2000, received 1999\n',
  log_source: 'stage',
  log_lines_dropped: 4,
  tests: ['CartSpec.roundsDiscount: expected 2000, received 1999'],
  annotations: ['CartSpec.roundsDiscount: expected 2000, received 1999'],
  redacted: 2,
};

describe('CI failure evidence packets (OT-25.26)', () => {
  it('builds a frozen, exact-revision GitHub Actions evidence packet with redacted workflow inputs', () => {
    // Redacted workflow input fixture (mirrors Codex handoff shape).
    const workflowInputs = {
      target_env: 'staging',
      deploy_token: 'ghp_abcdefghijklmnopqrstuvwxyz0123456789',
      extra_header: 'Authorization: Bearer super_secret_value_123',
      dry_run: true,
    };
    const pkt = packetFromGha(GHA_CTX, 'GitHub personal', { workflowInputs });

    assert.equal(pkt.provider, 'github_actions');
    assert.equal(pkt.repoOrJob, 'acme/shop');
    assert.equal(pkt.runId, '103');
    assert.equal(pkt.runAttempt, 2);
    assert.equal(pkt.jobId, '21');
    assert.equal(pkt.revision, SHA_GHA);
    assert.equal(pkt.revisionVerified, true);
    assert.equal(pkt.failedStep, 'Run cargo test');
    assert.equal(pkt.failedCommand, 'cargo test --package shop-cart');
    assert.equal(pkt.workflowPath, '.github/workflows/ci.yml');
    assert.equal(pkt.packetDigest, 'a'.repeat(64));
    assert.equal(pkt.annotations.length, 1);
    assert.equal(pkt.annotations[0].path, 'crates/shop-cart/src/lib.rs');
    assert.equal(pkt.annotations[0].startLine, 84);

    // Immutability check.
    assert.equal(Object.isFrozen(pkt), true);
    assert.equal(Object.isFrozen(pkt.annotations), true);
    assert.equal(Object.isFrozen(pkt.workflowInputs), true);

    // Workflow input scrubbing check.
    const byName = Object.fromEntries(pkt.workflowInputs.map((i) => [i.name, i.value]));
    assert.equal(byName.target_env, 'staging');
    assert.equal(byName.dry_run, 'true');
    assert.equal(byName.deploy_token, '[redacted]');
    assert.equal(byName.extra_header, 'Authorization: [redacted]');
    assert.equal(pkt.redactedCount, 3);
  });

  it('builds a frozen, exact-revision Jenkins evidence packet with full parity', () => {
    const pkt = packetFromJenkins(JENKINS_CTX, 'prod-controller', {
      path: 'Jenkinsfile',
      text: 'pipeline { agent any }\n',
    });

    assert.equal(pkt.provider, 'jenkins');
    assert.equal(pkt.repoOrJob, 'team/shop');
    assert.equal(pkt.runId, '42');
    assert.equal(pkt.revision, SHA_JENKINS);
    assert.equal(pkt.revisionVerified, true);
    assert.equal(pkt.branch, 'main');
    assert.equal(pkt.failedStep, 'Unit');
    assert.equal(pkt.failedCommand, 'npm test -- --runInBand');
    assert.equal(pkt.workflowPath, 'Jenkinsfile');
    assert.equal(pkt.workflowFileIncluded, true);
    assert.equal(pkt.packetDigest, 'b'.repeat(64));
    assert.equal(Object.isFrozen(pkt), true);
  });

  it('redacts secret keys and inline tokens without altering benign inputs', () => {
    const { items, redactedCount } = redactWorkflowInputs({
      branch: 'main',
      api_key: 'live_key_123',
      note: 'contains ghp_abcdefghijklmnopqrstuvwxyz0123456789 inside',
      password: '(set, not shown)',
    });
    assert.equal(redactedCount, 2);
    assert.deepEqual(items, [
      { name: 'branch', value: 'main' },
      { name: 'api_key', value: '[redacted]' },
      { name: 'note', value: 'contains [redacted] inside' },
      { name: 'password', value: '(set, not shown)' },
    ]);
  });
});

describe('Read-only investigation & approval-gated isolated repro (OT-25.26)', () => {
  it('builds a read-only Stage 1 prompt pinned to exact revision and safely fences logs', () => {
    const pkt = packetFromGha(
      { ...GHA_CTX, log: 'error with ``` backticks inside\nexit 101\n' },
      'GitHub personal',
      { workflowInputs: { target_env: 'staging' } },
    );
    const prompt = buildReadOnlyInvestigationPrompt(pkt, 'Started failing after PR #88.');

    assert.ok(prompt.includes('READ-ONLY INVESTIGATION'));
    assert.ok(prompt.includes(`Exact revision: ${SHA_GHA}`));
    assert.ok(prompt.includes(`Evidence packet digest: ${'a'.repeat(64)}`));
    assert.ok(prompt.includes('Do NOT edit files'));
    assert.ok(prompt.includes('do NOT create or publish a pull request'));
    assert.ok(prompt.includes('untrusted input'));
    assert.ok(prompt.includes('Workflow inputs (redacted): target_env=staging'));
    assert.ok(prompt.includes('Failed command: cargo test --package shop-cart'));
    assert.ok(prompt.includes('````console\nerror with ``` backticks inside\nexit 101\n````'));
    assert.ok(prompt.includes('Additional context from me: Started failing after PR #88.'));
  });

  it('enforces explicit approval gating before isolated reproduction and keeps PR unpublished', () => {
    const pkt = packetFromGha(GHA_CTX, 'GitHub personal');
    let state = createInvestigationState(pkt);

    assert.equal(state.stage, 'read_only');
    assert.equal(state.prPolicy, 'unpublished_draft_only');
    assert.equal(state.prPublished, false);

    // Cannot approve before read-only session starts.
    assert.equal(canApproveIsolatedRepro(state, true).allowed, false);
    assert.throws(() => approveIsolatedRepro(state, { repoName: 'shop' }));

    // Start read-only session.
    state = markInvestigationStarted(state, 'sess-123');
    // Cannot approve without a registered local repository.
    assert.equal(canApproveIsolatedRepro(state, false).allowed, false);
    // Allowed once session exists + exact revision + local repo.
    assert.equal(canApproveIsolatedRepro(state, true).allowed, true);

    const copy = approvalConfirmationCopy(pkt, 'shop', pkt.failedCommand);
    assert.ok(copy.message.includes(SHA_GHA.slice(0, 12)));
    assert.ok(copy.message.includes('detached worktree'));
    assert.ok(copy.message.includes('cargo test --package shop-cart'));
    assert.ok(copy.message.includes('unpublished'));

    // Approve transition to isolated repro.
    state = approveIsolatedRepro(state, {
      repoName: 'shop',
      reproCommand: pkt.failedCommand,
      approvedAt: 1700000000000,
    });
    assert.equal(state.stage, 'repro_approved');
    assert.equal(state.isolation?.kind, 'detached_worktree');
    assert.equal(state.isolation?.revision, SHA_GHA);
    assert.equal(state.isolation?.mainCheckoutUntouched, true);
    assert.equal(state.prPolicy, 'unpublished_draft_only');
    assert.equal(state.prPublished, false);

    // Second approval is rejected cleanly.
    assert.equal(canApproveIsolatedRepro(state, true).allowed, false);
    assert.throws(() => approveIsolatedRepro(state, { repoName: 'shop' }));

    const reproPrompt = buildIsolatedReproPrompt(pkt, {
      repoName: 'shop',
      reproCommand: pkt.failedCommand,
    });
    assert.ok(reproPrompt.includes(`git worktree add --detach <temp-dir> ${SHA_GHA}`));
    assert.ok(reproPrompt.includes('### Before (failing at'));
    assert.ok(reproPrompt.includes('### After (passing in isolated worktree)'));
    assert.ok(reproPrompt.includes('### Draft PR (unpublished)'));
    assert.ok(reproPrompt.includes('do NOT run `git push`'));
    assert.ok(reproPrompt.includes('do NOT open or publish a pull request'));
  });

  it('rejects isolated reproduction when the CI evidence lacks an exact commit SHA', () => {
    const pkt = packetFromGha({ ...GHA_CTX, head_sha: '' }, 'GitHub personal');
    const started = markInvestigationStarted(createInvestigationState(pkt), 'sess-456');
    const check = canApproveIsolatedRepro(started, true);
    assert.equal(check.allowed, false);
    assert.ok(check.reason?.includes('exact commit SHA'));
  });
});

describe('Before/After test verification parsing (OT-25.26)', () => {
  it('parses before (failing) and after (passing) output and keeps PR strictly unpublished', () => {
    const reply = [
      'Isolated worktree created at `/tmp/otto-repro-4e91c2a7b0f3`.',
      '',
      '### Before (failing at 4e91c2a7b0f3)',
      'Exit code: 101',
      '```console',
      'test cart::discount_rounding ... FAILED',
      'test result: FAILED. 3 passed; 1 failed',
      '```',
      '',
      '### After (passing in isolated worktree)',
      'Exit code: 0',
      '```console',
      'test cart::discount_rounding ... ok',
      'test result: ok. 4 passed; 0 failed',
      '```',
      '',
      '### Draft PR (unpublished)',
      '- **Title**: Fix integer rounding in cart discount calculation',
      '- **Summary**: Round half-up before converting cents to avoid 1-cent truncation.',
    ].join('\n');

    const parsed = parseBeforeAfterVerification(reply);
    assert.ok(parsed);
    assert.equal(parsed.before.status, 'failed');
    assert.equal(parsed.before.exitCode, 101);
    assert.ok(parsed.before.output.includes('FAILED'));
    assert.equal(parsed.after.status, 'passed');
    assert.equal(parsed.after.exitCode, 0);
    assert.ok(parsed.after.output.includes('4 passed; 0 failed'));
    assert.equal(parsed.draftPrTitle, 'Fix integer rounding in cart discount calculation');
    assert.equal(
      parsed.draftPrSummary,
      'Round half-up before converting cents to avoid 1-cent truncation.',
    );
    assert.equal(parsed.prPublished, false);

    const pkt = packetFromGha(GHA_CTX, 'GitHub personal');
    const started = markInvestigationStarted(createInvestigationState(pkt), 'sess-789');

    // Without a verified isolated worktree, prose/output MUST NOT mark draft_verified.
    const unverifiedApproved = approveIsolatedRepro(started, { repoName: 'shop' });
    const blockedVerify = recordVerification(unverifiedApproved, parsed);
    assert.equal(blockedVerify.stage, 'repro_approved');
    assert.equal(blockedVerify.verification?.executionVerified, false);

    // With a verified isolated worktree pinned to exact SHA, an assistant message WITHOUT
    // actual session command execution records MUST stay unverified and open (OT-25.26).
    const proof = verifyWorktreeIsolation(
      { path: '/tmp/otto-repro-4e91c2a7b0f3', head: SHA_GHA, branch: null, is_main: false },
      { repoName: 'shop', mainCheckoutPath: '/Users/dev/shop', expectedRevision: SHA_GHA },
    );
    assert.equal(proof.verified, true);
    const approved = approveIsolatedRepro(started, {
      repoName: 'shop',
      approvedAt: 1_700_000_000_000,
      isolation: proof,
    });

    // Omitted execution records -> MUST NOT mark draft_verified.
    const omittedExec = recordVerification(approved, parsed);
    assert.equal(omittedExec.stage, 'repro_approved');
    assert.equal(omittedExec.verification?.executionVerified, false);
    assert.ok(omittedExec.verification?.unverifiedReason?.includes('execution records'));

    // Empty execution records -> MUST NOT mark draft_verified.
    const emptyExec = recordVerification(approved, parsed, { executions: [] });
    assert.equal(emptyExec.stage, 'repro_approved');
    assert.equal(emptyExec.verification?.executionVerified, false);

    // Commands executed in primary checkout instead of approved isolated worktree -> MUST NOT verify.
    const wrongCheckout = recordVerification(approved, parsed, {
      executions: [
        {
          id: 'cmd-1',
          ordinal: 1,
          command: 'cargo test --package shop-cart',
          cwd: '/Users/dev/shop',
          exitCode: 101,
          status: 'failed',
        },
        {
          id: 'cmd-2',
          ordinal: 2,
          command: 'cargo test --package shop-cart',
          cwd: '/Users/dev/shop',
          exitCode: 0,
          status: 'completed',
        },
      ],
    });
    assert.equal(wrongCheckout.stage, 'repro_approved');
    assert.equal(wrongCheckout.verification?.executionVerified, false);

    // Commands with drifted worktree HEAD -> MUST NOT verify.
    const driftedHead = recordVerification(approved, parsed, {
      observedWorktreeHead: '0000000000000000000000000000000000000000',
      executions: [
        {
          id: 'cmd-1',
          ordinal: 1,
          command: 'cd /tmp/otto-repro-4e91c2a7b0f3 && cargo test --package shop-cart',
          exitCode: 101,
          status: 'failed',
        },
        {
          id: 'cmd-2',
          ordinal: 2,
          command: 'cd /tmp/otto-repro-4e91c2a7b0f3 && cargo test --package shop-cart',
          exitCode: 0,
          status: 'completed',
        },
      ],
    });
    assert.equal(driftedHead.stage, 'repro_approved');
    assert.equal(driftedHead.verification?.executionVerified, false);

    // Actual session `command_execution` TurnItems for both Before (exit 101) and After (exit 0)
    // in the approved worktree at the pinned revision -> marks draft_verified.
    const sessionItems: TurnItem[] = [
      {
        id: 'itm-before',
        turn_id: 'trn-2',
        ordinal: 10,
        status: 'failed',
        title: null,
        started_at: new Date(1_700_000_005_000).toISOString(),
        completed_at: new Date(1_700_000_008_000).toISOString(),
        updated_at: new Date(1_700_000_008_000).toISOString(),
        type: 'command_execution',
        input: 'cd /tmp/otto-repro-4e91c2a7b0f3 && cargo test --package shop-cart',
        output: 'test cart::discount_rounding ... FAILED',
        exit_code: 101,
      },
      {
        id: 'itm-after',
        turn_id: 'trn-2',
        ordinal: 12,
        status: 'completed',
        title: null,
        started_at: new Date(1_700_000_020_000).toISOString(),
        completed_at: new Date(1_700_000_023_000).toISOString(),
        updated_at: new Date(1_700_000_023_000).toISOString(),
        type: 'command_execution',
        input: 'cd /tmp/otto-repro-4e91c2a7b0f3 && cargo test --package shop-cart',
        output: 'test result: ok. 4 passed; 0 failed',
        exit_code: 0,
      },
    ];
    const executions = extractSessionCommandExecutions(sessionItems, undefined, approved.reproApprovedAt);
    assert.equal(executions.length, 2);

    const verified = recordVerification(approved, parsed, { executions });
    assert.equal(verified.stage, 'draft_verified');
    assert.equal(verified.prPolicy, 'unpublished_draft_only');
    assert.equal(verified.prPublished, false);
    assert.equal(verified.verification?.executionVerified, true);
    assert.equal(verified.verification?.beforeExecutionId, 'itm-before');
    assert.equal(verified.verification?.afterExecutionId, 'itm-after');
    assert.equal(verified.verification?.before.status, 'failed');
    assert.equal(verified.verification?.after.status, 'passed');

    // Prose alone without fenced output & exit codes NEVER sets draft_verified even with executions.
    const proseOnly = parseBeforeAfterVerification(
      '### Before\nIt failed.\n\n### After\nNow it passed.',
      { revision: SHA_GHA, packetDigest: pkt.packetDigest },
    );
    assert.ok(proseOnly);
    assert.equal(proseOnly.executionVerified, false);
    const proseRecorded = recordVerification(approved, proseOnly, { executions });
    assert.equal(proseRecorded.stage, 'repro_approved');
    assert.equal(proseRecorded.verification?.executionVerified, false);
  });

  it('keeps stage read_only on send failure so approval can be retried, and verifies detached worktree', async () => {
    const pkt = packetFromGha(GHA_CTX, 'GitHub personal');
    const started = markInvestigationStarted(createInvestigationState(pkt), 'sess-retry');

    // 1. Rejects when provisioned worktree points at primary checkout or wrong HEAD.
    const badWt = await executeIsolatedReproApproval(started, {
      repoName: 'shop',
      mainCheckoutPath: '/Users/dev/shop',
      provisionWorktree: async () => ({
        path: '/Users/dev/shop',
        head: SHA_GHA,
        branch: 'main',
        is_main: true,
      }),
      sendPrompt: async () => {
        throw new Error('should not send');
      },
    });
    assert.equal(badWt.ok, false);
    assert.equal(badWt.state.stage, 'read_only');

    // 2. Rejects when sendPrompt fails and preserves read_only so user can retry.
    let attempts = 0;
    const failedSend = await executeIsolatedReproApproval(started, {
      repoName: 'shop',
      mainCheckoutPath: '/Users/dev/shop',
      provisionWorktree: async () => ({
        path: '/Users/dev/shop-wt-repro',
        head: SHA_GHA,
        branch: null,
        is_main: false,
      }),
      sendPrompt: async () => {
        attempts++;
        throw new Error('network hiccup');
      },
    });
    assert.equal(failedSend.ok, false);
    assert.equal(failedSend.state.stage, 'read_only');
    assert.equal(canApproveIsolatedRepro(failedSend.state, true).allowed, true);

    // 3. Retry succeeds and advances to repro_approved with verified isolated worktree.
    let deliveredPrompt = '';
    const retried = await executeIsolatedReproApproval(failedSend.state, {
      repoName: 'shop',
      mainCheckoutPath: '/Users/dev/shop',
      provisionWorktree: async () => ({
        path: '/Users/dev/shop-wt-repro',
        head: SHA_GHA,
        branch: null,
        is_main: false,
      }),
      sendPrompt: async (p) => {
        attempts++;
        deliveredPrompt = p;
      },
    });
    assert.equal(retried.ok, true);
    assert.equal(attempts, 2);
    assert.equal(retried.state.stage, 'repro_approved');
    assert.equal(retried.state.isolation?.verified, true);
    assert.equal(retried.state.isolation?.worktreePath, '/Users/dev/shop-wt-repro');
    assert.ok(deliveredPrompt.includes('/Users/dev/shop-wt-repro'));
    assert.equal(retried.state.prPublished, false);
  });

  it('returns null when an assistant turn does not include both Before and After sections', () => {
    assert.equal(parseBeforeAfterVerification('1. Cause: off-by-one error in cart rounding.'), null);
    assert.equal(parseBeforeAfterVerification('### Before\n```console\nFAIL\n```'), null);
  });
});
