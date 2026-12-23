<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  // The per-finding action bar for the Findings workflow board, on every row:
  // Dismiss (a false positive, with its reason) and Fix with agent — or Verify
  // resolved once there is a fix to check — inline, and everything else (jira /
  // require-approval / repo-rule / regression-test, then accept / waive) in one
  // ⋯ menu: seven equal buttons on every row was a wall nobody could scan. A finding gated on human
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
  import type { Snippet } from 'svelte';

  interface Props {
    finding: Finding;
    /** Where the finding is and who found it: the start of the same line. */
    lead?: Snippet;
    /** Patch the board's copy with the server's updated finding. */
    onupdated: (f: Finding) => void;
  }
  let { finding, lead, onupdated }: Props = $props();

  // Which action is in flight (disables the whole bar). Empty = idle.
  let busy = $state('');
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
    verify: 'Verifying…',
    approve: 'Approving…',
    deny: 'Denying…',
  };

  /** Run an action that returns the updated finding; report it back + toast. */
  async function run(
    label: string,
    fn: () => Promise<Finding>,
    ok: string,
  ): Promise<void> {
    if (busy) return;
    busy = label;
    try {
      const f = await fn();
      onupdated(f);
      toasts.success(ok);
    } catch (e) {
      toastError(`Couldn’t ${label}`, e);
    } finally {
      busy = '';
    }
  }

  // Agent-backed actions return { finding, session_id? } — unwrap the finding.
  async function runAgent(
    label: string,
    fn: () => Promise<{ finding: Finding; session_id?: string | null }>,
    ok: string,
  ): Promise<void> {
    if (busy) return;
    busy = label;
    try {
      const resp = await fn();
      onupdated(resp.finding);
      toasts.success(ok, resp.session_id ? 'Agent session started — watch it in Agents.' : undefined);
    } catch (e) {
      toastError(`Couldn’t ${label}`, e);
    } finally {
      busy = '';
    }
  }

  function doFix(): void {
    void runAgent('ask agent to fix', () => fixFinding(finding.id), 'Fix agent started');
  }
  function doVerify(): void {
    // Verify is judged synchronously and is evidence-based: say plainly when
    // it did NOT verify (and why) instead of a generic "started" toast.
    if (busy) return;
    busy = 'verify';
    verifyFinding(finding.id)
      .then((resp) => {
        onupdated(resp.finding);
        if (resp.finding.status === 'verified') {
          toasts.success('Verified', resp.note ?? undefined);
        } else {
          toasts.warn('Not verified', resp.note ?? undefined);
        }
      })
      .catch((e: unknown) => {
        toastError('Couldn’t verify the finding', e);
      })
      .finally(() => {
        busy = '';
      });
  }
  function doRegressionTest(): void {
    void runAgent(
      'add regression test',
      () => regressionTestFinding(finding.id),
      'Regression-test agent started',
    );
  }
  async function resolveFinding(kind: 'waive' | 'false_positive'): Promise<void> {
    if (busy) return;
    const id = finding.id;
    const waive = kind === 'waive';
    const reason = await confirmer.promptText(
      `Record why “${finding.title || finding.body.split('\n')[0]}” ${waive ? 'is being waived' : 'is a false positive'}. The reason stays in its history.`,
      { title: waive ? 'Waive finding' : 'Mark false positive', confirmLabel: waive ? 'Waive' : 'Mark false positive', placeholder: 'Reason' },
    );
    if (!reason || finding.id !== id) return;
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
    void run('require approval', () => requireApprovalFinding(finding.id), 'Approval required');
  }
  function doRepoRule(): void {
    // The repo-rule endpoint returns the RepoRule, not the Finding; refetch is
    // driven by the WS finding_updated. We just toast + note success here.
    if (busy) return;
    busy = 'add to repo rule';
    findingToRepoRule(finding.id, {})
      .then(() => {
        // Reflect the link locally so the button disables until the WS refetch.
        onupdated({ ...finding, repo_rule_id: 'pending' });
        toasts.success('Added to repo rules', 'It will be injected into future agent sessions.');
      })
      .catch((e: unknown) => {
        toastError('Couldn’t add it to the repository rules', e);
      })
      .finally(() => {
        busy = '';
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
    if (busy || (typeof jiraConfirming === 'boolean' && jiraConfirming) || (typeof destroyed === 'boolean' && destroyed)) return;
    const findingId = finding.id;
    const findingTitle = finding.title || finding.body.split('\n')[0];
    if (typeof jiraConfirming === 'boolean') jiraConfirming = true;
    // Several tracker accounts connected: the server won't guess which one — ask.
    let account: IssueAccount | undefined;
    let tracker = 'Jira';
    try {
      try {
        const accounts = await listIssueAccounts();
        if ((typeof destroyed === 'boolean' && destroyed) || finding.id !== findingId) return;
        if (accounts.length > 1) {
          const picked = await confirmer.choose(`Which account should ${key} be created in?`, {
            title: 'Choose an issue-tracker account',
            options: accounts.map((a) => ({
              label: `${a.label} (${trackerName(a)}) — ${a.base_url.replace(/^https?:\/\//, '')}`,
              value: a.id,
            })),
          });
          if (!picked.value || (typeof destroyed === 'boolean' && destroyed) || finding.id !== findingId) return;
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
      if (!ok || busy || (typeof destroyed === 'boolean' && destroyed) || finding.id !== findingId) return;
    } finally {
      if (typeof jiraConfirming === 'boolean') jiraConfirming = false;
    }
    busy = 'convert to Jira';
    try {
      const f = await findingToJira(findingId, { project_key: key, account_id: account?.id });
      if ((typeof destroyed === 'boolean' && destroyed) || finding.id !== findingId) return;
      onupdated(f);
      toasts.success(`${tracker} issue created`, f.jira_key ?? undefined);
      jiraOpen = false;
      jiraKey = '';
    } catch (e) {
      // 400 {code:'invalid'} when no account is configured — show its message.
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError(`Couldn’t convert it to a ${tracker} issue`, e);
    } finally {
      busy = '';
    }
  }

  // --- Overflow menu (accept / waive / approve / reject) ---------------------
  function openOverflow(e: MouseEvent): void {
    const items: MenuItem[] = [
      {
        label: convertedLabel ?? 'Convert to issue…',
        icon: 'ticket',
        disabled: !canJira || !!busy,
        action: openJira,
      },
      {
        label: finding.linked_test ? 'Regression test added' : 'Add regression test',
        icon: 'check',
        disabled: !canRegressionTest || !!busy,
        action: doRegressionTest,
      },
      {
        label: finding.repo_rule_id ? 'In repo rules' : 'Add to repo rules',
        icon: 'book',
        disabled: !canRepoRule || !!busy,
        action: doRepoRule,
      },
      {
        label: finding.requires_human_approval ? 'Approval required' : 'Require human approval',
        icon: 'userCheck',
        disabled: !canRequireApproval || !!busy,
        action: doRequireApproval,
      },
      // Inline once there is nothing left to fix.
      ...(canFix && canVerify ? [{ label: 'Verify resolved', icon: 'check' as const, disabled: !!busy, action: doVerify }] : []),
      { separator: true },
    ];
    items.push({
      label: 'Accept',
      disabled: !canAccept || !!busy,
      action: () => void run('accept', () => acceptFinding(finding.id), 'Accepted'),
    });
    items.push({
      label: 'Waive…',
      disabled: !canWaive || !!busy,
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
      disabled={!!busy}
      denyTarget="this finding"
      denyTitle="Deny finding"
      onapprove={() => run('approve', () => approveFinding(finding.id, 'approve'), 'Approved')}
      ondeny={(reason) => run('deny', () => approveFinding(finding.id, 'reject', reason ?? undefined), 'Denied')}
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

<div class="fa">
  {#if lead}<div class="fa-lead">{@render lead()}</div>{/if}
  {#if canFalsePositive}
    <button class="btn small ghost" disabled={!!busy} onclick={doFalsePositive}
      title="Not a problem: mark it a false positive, with the reason">Dismiss</button>
  {/if}
  {#if canFix}
    <button class="btn small" disabled={!!busy} onclick={doFix} title="Start an agent session that fixes this finding">
      <Icon name="zap" size={12} />
      {busy === 'ask agent to fix' ? 'Starting…' : 'Fix with agent'}
    </button>
  {:else if canVerify}
    <button class="btn small" disabled={!!busy} onclick={doVerify} title="Check the evidence that this finding is resolved">
      <Icon name="check" size={12} />
      {busy === 'verify' ? 'Verifying…' : 'Verify resolved'}
    </button>
  {/if}
  {#if busy && busy !== 'ask agent to fix' && (busy !== 'verify' || canFix)}
    <span class="fa-busy dim">{BUSY_TEXT[busy] ?? 'Saving…'}</span>
  {/if}
  <button
    class="icon-btn fa-overflow"
    onclick={openOverflow}
    aria-label="More actions for this finding"
    title="More actions for this finding"
  ><Icon name="more" size={14} /></button>
</div>

{#if jiraOpen}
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
    <button class="btn small primary" disabled={!!busy || !jiraKey.trim()} onclick={() => void submitJira()}>
      {busy === 'convert to Jira' ? 'Creating…' : 'Create issue…'}
    </button>
  </div>
{/if}

<style>
  .fa {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    margin-top: 4px;
    align-items: center;
    justify-content: flex-end;
  }
  .fa-lead { flex: 1 1 220px; min-width: 0; }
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
