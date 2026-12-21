<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // The per-finding action bar for the Findings workflow board: the two headline
  // actions (ask an agent to fix / verify resolved) inline, and everything else
  // (jira / false-positive / require-approval / repo-rule / regression-test,
  // then accept / waive) in one ⋯ menu — seven equal buttons
  // on every card was a wall nobody could scan. A finding gated on human
  // approval gets its own visible Approve / Deny… row (the shared
  // ApprovalActions) instead of two buried menu items.
  // Each button is disabled per the legal status transitions (mirrors
  // FindingStatus::can_transition in crates/otto-core/src/finding.rs); on click it
  // calls the client method and reports the updated finding back to the board (the
  // finding_updated WS event also drives a refetch).
  import { announce } from '../../lib/announce.svelte';
  import { toastError } from '../../lib/toastError';
  import {
    acceptFinding,
    waiveFinding,
    falsePositiveFinding,
    requireApprovalFinding,
    approveFinding,
    findingToJira,
    findingToRepoRule,
    fixFinding,
    verifyFinding,
    regressionTestFinding,
  } from '../../lib/api/client';
  import type { Finding, IssueAccount } from '../../lib/api/types';
  import { listIssueAccounts } from '../../lib/api/issues';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { confirmOutward } from '../../lib/confirmOutward';
  import ApprovalActions from '../../lib/components/ApprovalActions.svelte';
  import ApprovalOutcome from '../../lib/components/ApprovalOutcome.svelte';
  import Icon from '../../lib/components/Icon.svelte';

  interface Props {
    finding: Finding;
    /** Patch the board's copy with the server's updated finding. */
    onupdated: (f: Finding) => void;
    /** Disable all mutations when repository/workspace ownership isn't verified. */
    disabled?: boolean;
    /** Tooltip shown on disabled controls when `disabled` is true. */
    disabledReason?: string | null;
    /** Saved unsafe-fix annotation blocking one-click auto-apply (OT-15.07). */
    unsafeFixBlockedReason?: string | null;
  }
  let {
    finding,
    onupdated,
    disabled = false,
    disabledReason = null,
    unsafeFixBlockedReason = null,
  }: Props = $props();

  // Which action is in flight (disables the whole bar). Empty = idle.
  let busy = $state('');
  let actionSeq = 0;
  let lastFindingId = '';
  $effect(() => {
    const id = finding.id;
    if (lastFindingId !== '' && lastFindingId !== id) {
      actionSeq++;
      busy = '';
      jiraOpen = false;
      jiraKey = '';
    }
    lastFindingId = id;
  });
  // The busy line is spoken through the shell's announcer (an inserted
  // status element is silent); the two buttons that relabel themselves are not.
  $effect(() => {
    if (busy && busy !== 'ask agent to fix' && busy !== 'verify') announce(BUSY_TEXT[busy] ?? 'Saving…');
  });
  // Inline "Convert to Jira" project-key input.
  let jiraOpen = $state(false);
  let jiraKey = $state('');

  // --- legal-transition gates (mirror the Rust transition table) -------------
  const canAccept = $derived(finding.status === 'open');
  const canFix = $derived(finding.status === 'open' || finding.status === 'accepted');
  const canVerify = $derived(
    finding.status === 'accepted' || finding.status === 'fixed' || finding.status === 'verified',
  );
  const canFalsePositive = $derived(
    ['open', 'accepted', 'fixed', 'verified'].includes(finding.status),
  );
  const canWaive = $derived(['open', 'accepted', 'fixed'].includes(finding.status));
  const canRequireApproval = $derived(!finding.requires_human_approval);
  const canApprove = $derived(finding.requires_human_approval && !finding.approved_at);
  const canJira = $derived(!finding.jira_key);
  const canRepoRule = $derived(!finding.repo_rule_id);
  const canRegressionTest = $derived(!finding.linked_test);

  // Names the in-flight action in the status line (the bar's own buttons name theirs).
  const BUSY_TEXT: Record<string, string> = {
    'mark false positive': 'Marking false positive…',
    'require approval': 'Requiring approval…',
    'add to repo rule': 'Adding to repo rules…',
    'convert to Jira': 'Creating the issue…',
    accept: 'Accepting…',
    waive: 'Waiving…',
    approve: 'Approving…',
    deny: 'Denying…',
  };

  /** Run an action that returns the updated finding; report it back + toast. */
  async function run(
    label: string,
    fn: () => Promise<Finding>,
    ok: string,
  ): Promise<void> {
    if (busy || (typeof disabled === 'boolean' && disabled)) return;
    const targetId = finding.id;
    const targetRepoId = finding.repo_id;
    const targetReviewId = finding.review_id;
    const seq = typeof actionSeq === 'number' ? ++actionSeq : 0;
    const stillCurrent = (): boolean =>
      !(typeof destroyed === 'boolean' && destroyed)
      && finding.id === targetId
      && finding.repo_id === targetRepoId
      && finding.review_id === targetReviewId
      && (typeof actionSeq !== 'number' || actionSeq === seq);
    busy = label;
    try {
      const f = await fn();
      if (!stillCurrent()) return;
      onupdated(f);
      toasts.success(ok);
    } catch (e) {
      if (stillCurrent()) toastError(`Couldn’t ${label}`, e);
    } finally {
      if (typeof actionSeq !== 'number' || actionSeq === seq) busy = '';
    }
  }

  // Agent-backed actions return { finding, session_id? } — unwrap the finding.
  async function runAgent(
    label: string,
    fn: () => Promise<{ finding: Finding; session_id?: string | null }>,
    ok: string,
  ): Promise<void> {
    if (busy || (typeof disabled === 'boolean' && disabled)) return;
    const targetId = finding.id;
    const targetRepoId = finding.repo_id;
    const targetReviewId = finding.review_id;
    const seq = typeof actionSeq === 'number' ? ++actionSeq : 0;
    const stillCurrent = (): boolean =>
      !(typeof destroyed === 'boolean' && destroyed)
      && finding.id === targetId
      && finding.repo_id === targetRepoId
      && finding.review_id === targetReviewId
      && (typeof actionSeq !== 'number' || actionSeq === seq);
    busy = label;
    try {
      const resp = await fn();
      if (!stillCurrent()) return;
      onupdated(resp.finding);
      toasts.success(ok, resp.session_id ? 'Agent session started — watch it in Agents.' : undefined);
    } catch (e) {
      if (stillCurrent()) toastError(`Couldn’t ${label}`, e);
    } finally {
      if (typeof actionSeq !== 'number' || actionSeq === seq) busy = '';
    }
  }

  async function doFix(): Promise<void> {
    if (unsafeFixBlockedReason) {
      const proceed = await confirmer.ask(
        `This suggested fix was annotated as unsafe and auto-apply is blocked:\n\n${unsafeFixBlockedReason}\n\nLaunch a manual fix session anyway?`,
        {
          title: 'Unsafe suggested fix blocked',
          confirmLabel: 'Run manual fix anyway',
          danger: true,
        },
      );
      if (!proceed) return;
    }
    const id = finding.id;
    void runAgent('ask agent to fix', () => fixFinding(id), 'Fix agent started');
  }
  interface VerifyFindingPayload {
    finding: Finding;
    session_id?: string | null;
    note?: string | null;
    outcome?: 'verified' | 'failed' | 'unverified';
    verified_commit?: string | null;
    baseline_commit?: string | null;
    baseline_outcome?: 'failed' | 'passed' | 'unverified' | null;
    baseline_summary?: string | null;
    fixed_summary?: string | null;
  }
  function doVerify(): void {
    // Verify is judged synchronously and is evidence-based: read the explicit
    // latest `outcome` separate from historical `finding.status` (OT-15.28) so
    // re-verifying a previously verified finding never shows a false "Verified"
    // toast when the latest check is unverified or failed.
    if (busy || (typeof disabled === 'boolean' && disabled)) return;
    const targetId = finding.id;
    const targetRepoId = finding.repo_id;
    const targetReviewId = finding.review_id;
    const seq = typeof actionSeq === 'number' ? ++actionSeq : 0;
    const stillCurrent = (): boolean =>
      !(typeof destroyed === 'boolean' && destroyed)
      && finding.id === targetId
      && finding.repo_id === targetRepoId
      && finding.review_id === targetReviewId
      && (typeof actionSeq !== 'number' || actionSeq === seq);
    busy = 'verify';
    verifyFinding(targetId)
      .then((raw) => {
        const resp = raw as VerifyFindingPayload;
        if (!stillCurrent()) return;
        onupdated(resp.finding);
        const latestOutcome =
          resp.outcome ?? (resp.finding.status === 'verified' ? 'verified' : 'unverified');
        if (latestOutcome === 'verified') {
          const beforeAfter =
            resp.baseline_outcome && resp.baseline_commit
              ? `Before (${resp.baseline_commit.slice(0, 8)}): ${resp.baseline_outcome} → After: ${resp.note ?? 'passed'}`
              : (resp.note ?? undefined);
          toasts.success('Verified', beforeAfter);
        } else if (latestOutcome === 'failed') {
          const detail =
            resp.finding.status === 'verified'
              ? `${resp.note ?? 'Linked test failed.'} (Prior verification remains in history.)`
              : (resp.note ?? undefined);
          toasts.error('Linked test didn’t pass', detail);
        } else {
          const detail =
            resp.finding.status === 'verified'
              ? `${resp.note ?? 'Latest check could not verify the fix.'} (Prior verification remains in history.)`
              : (resp.note ?? undefined);
          toasts.warn('Not verified', detail);
        }
      })
      .catch((e: unknown) => {
        if (stillCurrent()) toastError('Couldn’t verify the finding', e);
      })
      .finally(() => {
        if (typeof actionSeq !== 'number' || actionSeq === seq) busy = '';
      });
  }
  function doRegressionTest(): void {
    const id = finding.id;
    void runAgent(
      'add regression test',
      () => regressionTestFinding(id),
      'Regression-test agent started',
    );
  }
  async function resolveFinding(kind: 'waive' | 'false_positive'): Promise<void> {
    if (busy || (typeof disabled === 'boolean' && disabled)) return;
    const id = finding.id;
    const targetRepoId = finding.repo_id;
    const targetReviewId = finding.review_id;
    const waive = kind === 'waive';
    const reason = await confirmer.promptText(
      `Record why “${finding.title || finding.body.split('\n')[0]}” ${waive ? 'is being waived' : 'is a false positive'}. The reason stays in its history.`,
      { title: waive ? 'Waive finding' : 'Mark false positive', confirmLabel: waive ? 'Waive' : 'Mark false positive', placeholder: 'Reason' },
    );
    if (!reason || (typeof destroyed === 'boolean' && destroyed) || (typeof disabled === 'boolean' && disabled) || finding.id !== id || finding.repo_id !== targetRepoId || finding.review_id !== targetReviewId) return;
    await run(
      waive ? 'waive' : 'mark false positive',
      () => waive ? waiveFinding(id, reason) : falsePositiveFinding(id, reason),
      waive ? 'Waived' : 'Marked false positive',
    );
  }
  function doFalsePositive(): void {
    void resolveFinding('false_positive');
  }
  function doRequireApproval(): void {
    const id = finding.id;
    void run('require approval', () => requireApprovalFinding(id), 'Approval required');
  }
  function doRepoRule(): void {
    // The repo-rule endpoint returns the RepoRule, not the Finding; refetch is
    // driven by the WS finding_updated. We just toast + note success here.
    if (busy || (typeof disabled === 'boolean' && disabled)) return;
    const snap = finding;
    const seq = typeof actionSeq === 'number' ? ++actionSeq : 0;
    const stillCurrent = (): boolean =>
      !(typeof destroyed === 'boolean' && destroyed)
      && finding.id === snap.id
      && finding.repo_id === snap.repo_id
      && finding.review_id === snap.review_id
      && (typeof actionSeq !== 'number' || actionSeq === seq);
    busy = 'add to repo rule';
    findingToRepoRule(snap.id, {})
      .then(() => {
        if (!stillCurrent()) return;
        // Reflect the link locally so the button disables until the WS refetch.
        onupdated({ ...snap, repo_rule_id: 'pending' });
        toasts.success('Added to repo rules', 'It will be injected into future agent sessions.');
      })
      .catch((e: unknown) => {
        if (stillCurrent()) toastError('Couldn’t add it to the repository rules', e);
      })
      .finally(() => {
        if (typeof actionSeq !== 'number' || actionSeq === seq) busy = '';
      });
  }

  // --- Convert to Jira (inline project-key input) ----------------------------
  function openJira(): void {
    jiraOpen = true;
    jiraKey = '';
  }
  function cancelJira(): void {
    jiraOpen = false;
    jiraKey = '';
  }
  function trackerName(a: IssueAccount): string {
    return a.provider === 'linear' ? 'Linear' : 'Jira';
  }
  /** The tracker a converted finding landed in, read off its stored issue link (the finding
   *  keeps no provider). Null when the link doesn't say — the label then stays neutral. */
  function trackerFromUrl(url: string | null): string | null {
    if (!url) return null;
    try {
      const u = new URL(url);
      if (/(^|\.)linear\.app$/i.test(u.hostname)) return 'Linear';
      if (/(^|\.)atlassian\.net$/i.test(u.hostname) || u.pathname.includes('/browse/')) return 'Jira';
    } catch {
      /* not a URL — unknown tracker */
    }
    return null;
  }
  const convertedLabel = $derived.by((): string | null => {
    if (!finding.jira_key) return null;
    const tracker = trackerFromUrl(finding.jira_url);
    return tracker ? `In ${tracker} as ${finding.jira_key}` : `Tracked as ${finding.jira_key}`;
  });

  let jiraConfirming = false;
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
  });

  async function submitJira(): Promise<void> {
    const key = jiraKey.trim().toUpperCase();
    if (!key) {
      toasts.warn('Enter a project or team key');
      return;
    }
    if (busy || (typeof disabled === 'boolean' && disabled) || (typeof jiraConfirming === 'boolean' && jiraConfirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    const findingId = finding.id;
    const targetRepoId = finding.repo_id;
    const targetReviewId = finding.review_id;
    const findingTitle = finding.title || finding.body.split('\n')[0];
    if (typeof jiraConfirming === 'boolean') jiraConfirming = true;
    // Several tracker accounts connected: the server won't guess which one — ask.
    let account: IssueAccount | undefined;
    let tracker = 'Jira';
    try {
      try {
        const accounts = await listIssueAccounts();
        if ((typeof destroyed === 'boolean' && destroyed) || (typeof disabled === 'boolean' && disabled) || finding.id !== findingId || finding.repo_id !== targetRepoId || finding.review_id !== targetReviewId) return;
        if (accounts.length > 1) {
          const picked = await confirmer.choose(`Which account should ${key} be created in?`, {
            title: 'Choose an issue-tracker account',
            options: accounts.map((a) => ({
              label: `${a.label} (${trackerName(a)}) — ${a.base_url.replace(/^https?:\/\//, '')}`,
              value: a.id,
            })),
          });
          if (!picked.value || (typeof destroyed === 'boolean' && destroyed) || (typeof disabled === 'boolean' && disabled) || finding.id !== findingId || finding.repo_id !== targetRepoId || finding.review_id !== targetReviewId) return;
          account = accounts.find((a) => a.id === picked.value);
        } else {
          account = accounts[0];
        }
      } catch (e) {
        if (!(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t load issue-tracker accounts', e);
        return;
      }
      tracker = account ? trackerName(account) : 'Jira';
      const container = tracker === 'Linear' ? 'team' : 'project';
      // Creating an issue is outward-facing: say where it lands and who sees it.
      const ok = await confirmOutward({
        verb: `Create ${tracker} issue`,
        where: account ? `${tracker} ${container} ${key} on ${account.base_url}` : `${tracker} ${container} ${key}`,
        what: findingTitle,
        who: 'Everyone with access to the project; watchers may be notified.',
      });
      if (!ok || busy || (typeof destroyed === 'boolean' && destroyed) || (typeof disabled === 'boolean' && disabled) || finding.id !== findingId || finding.repo_id !== targetRepoId || finding.review_id !== targetReviewId) return;
    } finally {
      if (typeof jiraConfirming === 'boolean') jiraConfirming = false;
    }
    const seq = typeof actionSeq === 'number' ? ++actionSeq : 0;
    busy = 'convert to Jira';
    try {
      const f = await findingToJira(findingId, { project_key: key, account_id: account?.id });
      if ((typeof destroyed === 'boolean' && destroyed) || finding.id !== findingId || finding.repo_id !== targetRepoId || finding.review_id !== targetReviewId || (typeof actionSeq === 'number' && actionSeq !== seq)) return;
      onupdated(f);
      toasts.success(`${tracker} issue created`, f.jira_key ?? undefined);
      jiraOpen = false;
      jiraKey = '';
    } catch (e) {
      // 400 {code:'invalid'} when no account is configured — show its message.
      if (!(typeof destroyed === 'boolean' && destroyed) && finding.id === findingId) toastError(`Couldn’t convert it to a ${tracker} issue`, e);
    } finally {
      if (typeof actionSeq !== 'number' || actionSeq === seq) busy = '';
    }
  }

  // --- Overflow menu (accept / waive / approve / reject) ---------------------
  function openOverflow(e: MouseEvent): void {
    const locked = disabled || !!busy;
    const items: MenuItem[] = [
      {
        label: convertedLabel ?? 'Convert to issue…',
        icon: 'ticket',
        disabled: !canJira || locked,
        action: openJira,
      },
      {
        label: finding.linked_test ? 'Regression test added' : 'Add regression test',
        icon: 'check',
        disabled: !canRegressionTest || locked,
        action: doRegressionTest,
      },
      {
        label: finding.repo_rule_id ? 'In repo rules' : 'Add to repo rules',
        icon: 'book',
        disabled: !canRepoRule || locked,
        action: doRepoRule,
      },
      {
        label: finding.requires_human_approval ? 'Approval required' : 'Require human approval',
        icon: 'userCheck',
        disabled: !canRequireApproval || locked,
        action: doRequireApproval,
      },
      {
        label: 'Mark false positive…',
        icon: 'eyeOff',
        disabled: !canFalsePositive || locked,
        action: doFalsePositive,
      },
      { separator: true },
    ];
    items.push({
      label: 'Accept',
      disabled: !canAccept || locked,
      action: () => { const id = finding.id; void run('accept', () => acceptFinding(id), 'Accepted'); },
    });
    items.push({
      label: 'Waive…',
      disabled: !canWaive || locked,
      action: () => void resolveFinding('waive'),
    });
    ctxMenu.show(e, items);
  }
</script>

{#if canApprove}
  <div class="fa-gate" role="group" aria-label="Approval needed">
    <span class="fa-gate-text">This finding needs a human decision. Approving accepts it; denying marks it a false positive.</span>
    <ApprovalActions
      busy={busy === 'approve' ? 'approve' : busy === 'deny' ? 'deny' : null}
      disabled={disabled || !!busy}
      denyTarget="this finding"
      denyTitle="Deny finding"
      onapprove={() => { const id = finding.id; return run('approve', () => approveFinding(id, 'approve'), 'Approved'); }}
      ondeny={(reason) => { const id = finding.id; return run('deny', () => approveFinding(id, 'reject', reason ?? undefined), 'Denied'); }}
    />
  </div>
{:else if finding.approval_decision && finding.approved_at}
  <div class="fa-gate-done">
    <ApprovalOutcome
      outcome={finding.approval_decision === 'approved' ? 'approved' : 'denied'}
      by={finding.approved_by}
      at={finding.approved_at}
    />
  </div>
{/if}

{#if unsafeFixBlockedReason}
  <div class="fa-unsafe-block" role="note" aria-label="Unsafe fix blocked">
    <Icon name="warning" size={12} />
    <span><strong>Auto-apply blocked:</strong> {unsafeFixBlockedReason}</span>
  </div>
{/if}

<div class="fa">
  <button
    class="btn small"
    disabled={disabled || !canFix || !!busy}
    onclick={() => void doFix()}
    title={disabled && disabledReason ? disabledReason : unsafeFixBlockedReason ? `Unsafe fix blocked: ${unsafeFixBlockedReason}` : canFix ? 'Start an agent session that fixes this finding' : 'Only open or accepted findings can be sent for a fix'}
  >
    <Icon name="zap" size={12} />
    {busy === 'ask agent to fix' ? 'Starting…' : unsafeFixBlockedReason ? 'Fix blocked (override…)' : 'Ask agent to fix'}
  </button>
  <button
    class="btn small"
    disabled={disabled || !canVerify || !!busy}
    onclick={doVerify}
    title={disabled && disabledReason ? disabledReason : canVerify ? 'Check the evidence that this finding is resolved' : 'Accept or fix the finding first'}
  >
    <Icon name="check" size={12} />
    {busy === 'verify' ? 'Verifying…' : 'Verify resolved'}
  </button>
  {#if busy && busy !== 'ask agent to fix' && busy !== 'verify'}
    <span class="fa-busy dim">{BUSY_TEXT[busy] ?? 'Saving…'}</span>
  {/if}
  <button
    class="icon-btn fa-overflow"
    disabled={disabled}
    onclick={openOverflow}
    aria-label="More actions for this finding"
    title={disabled && disabledReason ? disabledReason : 'More actions for this finding'}
  ><Icon name="more" size={14} /></button>
</div>

{#if jiraOpen && !disabled}
  <div class="fa-jira">
    <input dir="auto"
      class="fa-jira-input"
      placeholder="PROJ"
      aria-label="Project or team key"
      bind:value={jiraKey}
      onkeydown={(e) => {
        if (e.key === 'Enter' && !isImeComposing(e)) void submitJira();
        if (e.key === 'Escape') cancelJira();
      }}
    />
    <button class="btn small ghost" disabled={!!busy} onclick={cancelJira}>Cancel</button>
    <button class="btn small primary" disabled={disabled || !!busy || !jiraKey.trim()} onclick={() => void submitJira()}>
      {busy === 'convert to Jira' ? 'Creating…' : 'Create issue…'}
    </button>
  </div>
{/if}

<style>
  .fa {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 8px;
    align-items: center;
  }
  .fa-gate {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 12px;
    margin-top: 8px;
    padding: 8px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--warning-soft);
  }
  .fa-gate-done {
    margin-top: 8px;
  }
  .fa-gate-text {
    flex: 1 1 220px;
    min-width: 0;
    font-size: var(--fs-s);
  }
  .fa-unsafe-block {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-block-start: 8px;
    padding: 6px 10px;
    border: 1px solid color-mix(in srgb, var(--danger) 45%, var(--border));
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--text);
    font-size: var(--fs-xs);
  }
  .fa-busy {
    font-size: var(--fs-xs);
  }
  .fa-jira {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-top: 6px;
    flex-wrap: wrap;
  }
  .fa-jira-input {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 4px 8px;
    min-width: 200px;
    flex: 1 1 200px;
    max-width: 280px;
  }
  /* Touch targets on phone/tablet. */
  @media (max-width: 1024px) {
    .fa > button { min-block-size: var(--hit-min); min-inline-size: var(--hit-min); }
  }
</style>
