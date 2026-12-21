<script lang="ts">
  // Shared evidence-backed CI failure investigation & approval-gated isolated
  // reproduction pane (OT-25.26) used by both GitHub Actions and Jenkins.
  //
  // Stage 1: strictly read-only investigation pinned to the immutable evidence
  // packet's exact revision (approval-required, zero checkout mutation, zero
  // PR publish, zero CI credentials).
  // Stage 2: only after explicit human confirmation via `confirmer.ask()`,
  // sends the isolated worktree reproduction + before/after test prompt and
  // keeps any resulting PR strictly unpublished (local draft only).
  import DetailPane from '../../lib/components/side/DetailPane.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { api } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { toastError } from '../../lib/toastError';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import {
    getIdeRuntimeSessionPort,
    loadIdeRuntimeSessionPort,
    loadRuntimeThreadView,
    openInThreads,
    type RuntimeEmbedDraft,
    type RuntimeEmbedHandle,
    type RuntimeEmbedStatus,
    type RuntimeSessionPort,
  } from '../../lib/runtimeThreadPort';
  import { openIdeThread } from '../../lib/ideOpenThread';
  import { plural } from '../../lib/plural';
  import type { Repo, RuntimeAccessMode, TurnItem, WorktreeInfo } from '../../lib/api/types';
  import {
    approvalConfirmationCopy,
    buildReadOnlyInvestigationPrompt,
    canApproveIsolatedRepro,
    createInvestigationState,
    executeIsolatedReproApproval,
    extractSessionCommandExecutions,
    markInvestigationStarted,
    parseBeforeAfterVerification,
    recordVerification,
    shortDigest,
    shortRevision,
    type BeforeAfterVerification,
    type CiEvidencePacket,
    type CiInvestigationState,
  } from './investigationModel';
  import { ciInvestigationTracker } from './investigationTracker.svelte';

  interface Props {
    packet: Readonly<CiEvidencePacket> | null;
    loading: boolean;
    loadWhat: string;
    error: string;
    onretry: () => void;
    title: string;
    paneLegacyKey: string;
    testidPrefix: string;
    workspaceId: string;
    repo: Repo | null;
    missingFileHint?: string;
    threadTitle: string;
    startButtonLabel?: string;
    initialPrompt?: string | null;
    consentCopy?: string;
    ideFooterHint?: string;
    onclose: () => void;
  }

  let {
    packet,
    loading,
    loadWhat,
    error,
    onretry,
    title,
    paneLegacyKey,
    testidPrefix,
    workspaceId,
    repo,
    missingFileHint,
    threadTitle,
    startButtonLabel = 'Start read-only investigation',
    initialPrompt,
    consentCopy,
    ideFooterHint,
    onclose,
  }: Props = $props();

  const ThreadView = lazyComponent(loadRuntimeThreadView);

  let investigation = $state.raw<CiInvestigationState | null>(null);
  let phase = $state<'ready' | 'running' | 'finished'>('ready');
  let maximized = $state(false);
  let approving = $state(false);
  let embedHandle = $state.raw<RuntimeEmbedHandle | null>(null);
  let sessionPort = $state.raw<RuntimeSessionPort | null>(getIdeRuntimeSessionPort());
  let sawWork = false;
  let lastDigest = '';

  $effect(() => {
    const sid = sessionId;
    if (!sid || sessionPort) return;
    let alive = true;
    void loadIdeRuntimeSessionPort()
      .then((port) => {
        if (alive) sessionPort = port;
      })
      .catch(() => {
        /* runtime session port unavailable: missing execution records stay unverified */
      });
    return () => {
      alive = false;
    };
  });

  const sessionExecutions = $derived.by(() => {
    if (!sessionId || !sessionPort || !investigation) return [];
    const proj = sessionPort.runtimeViews.projections[sessionId];
    if (!proj) return [];
    return extractSessionCommandExecutions(proj.items, proj.output, investigation.reproApprovedAt);
  });

  // Bind state strictly to the current immutable packet digest.
  $effect(() => {
    const p = packet;
    if (!p) {
      investigation = null;
      lastDigest = '';
      phase = 'ready';
      return;
    }
    if (p.packetDigest !== lastDigest) {
      lastDigest = p.packetDigest;
      investigation = createInvestigationState(p);
      ciInvestigationTracker.register(p);
      phase = 'ready';
      sawWork = false;
      approving = false;
    }
  });

  const isResolved = $derived(
    packet
      ? ciInvestigationTracker.all.find((x) => x.investigationId === packet.packetDigest)?.resolved === true
      : false,
  );

  const prompt = $derived(
    initialPrompt !== undefined
      ? initialPrompt
      : packet
        ? buildReadOnlyInvestigationPrompt(packet)
        : null,
  );
  const sessionId = $derived(investigation?.sessionId ?? null);
  const stage = $derived(investigation?.stage ?? 'read_only');
  const verification = $derived(investigation?.verification ?? null);
  const reproCheck = $derived(
    investigation ? canApproveIsolatedRepro(investigation, !!repo) : { allowed: false, reason: undefined },
  );

  const stageBadge = $derived.by(() => {
    if (stage === 'draft_verified') return { tone: 'ok' as const, label: 'Verified draft · unpublished' };
    if (stage === 'repro_approved') return { tone: 'warn' as const, label: 'Isolated repro approved' };
    return { tone: 'info' as const, label: 'Read-only investigation' };
  });

  function status(st: RuntimeEmbedStatus): void {
    if (st === 'working' || st === 'needs-you') {
      sawWork = true;
      phase = 'running';
    } else if (phase === 'running' && sawWork) {
      phase = 'finished';
    }
  }

  function confirmAccess(m: RuntimeAccessMode): Promise<boolean> {
    // Stage 1 is strictly read-only: refuse leaving approval-required mode until isolated repro is approved.
    if (stage === 'read_only' && m !== 'approval-required') {
      return Promise.resolve(false);
    }
    return m === 'full-access'
      ? Promise.resolve(true)
      : confirmer.ask(
          'The agent may change files inside the isolated worktree without asking first. It still asks before other commands and may never push or publish a PR.',
          { title: 'Let the agent edit files?', confirmLabel: 'Allow edits' },
        );
  }

  const draft = $derived.by((): RuntimeEmbedDraft | undefined => {
    if (sessionId || !prompt || !workspaceId || !packet) return undefined;
    const p = prompt;
    const pkt = packet;
    return {
      workspaceId,
      cwd: repo?.path ?? null,
      title: threadTitle,
      defaultAccess: 'approval-required',
      confirmAccess,
      suggestions: [{ label: startButtonLabel, prompt: () => p }],
      placeholder: 'Or add what you know about this failure…',
      lead: consentLead,
      transformFirstPrompt: (text) =>
        initialPrompt !== undefined ? `${p}\n\nWhat I know: ${text}` : buildReadOnlyInvestigationPrompt(pkt, text),
      onstarted: (s) => {
        sawWork = false;
        phase = 'running';
        if (investigation) {
          investigation = markInvestigationStarted(investigation, s.id);
        }
      },
    };
  });

  async function requestIsolatedRepro(): Promise<void> {
    if (!investigation || !packet || !repo || !embedHandle || approving) return;
    if (!reproCheck.allowed) return;
    const copy = approvalConfirmationCopy(packet, repo.name, packet.failedCommand);
    const ok = await confirmer.ask(copy.message, {
      title: copy.title,
      confirmLabel: copy.confirmLabel,
    });
    if (!ok) return;
    approving = true;
    try {
      const targetRepo = repo;
      const targetPacket = packet;
      const handle = embedHandle;
      const result = await executeIsolatedReproApproval(investigation, {
        repoName: targetRepo.name,
        mainCheckoutPath: targetRepo.path,
        reproCommand: targetPacket.failedCommand,
        provisionWorktree: async (rev) => {
          const branch = `ci-repro-${shortDigest(targetPacket.packetDigest).slice(0, 8)}-${shortRevision(rev).slice(0, 8)}-${Date.now().toString(36).slice(-4)}`;
          return api.post<WorktreeInfo>(
            `/repos/${encodeURIComponent(targetRepo.id)}/worktrees`,
            { branch, base: rev },
          );
        },
        sendPrompt: (followUp) => handle.send(followUp, { accessMode: 'approval-required' }),
      });
      if (!result.ok) {
        toastError('Couldn’t start isolated reproduction', result.error);
        return;
      }
      // Advance ONLY after isolated worktree verification AND prompt delivery succeed.
      investigation = result.state;
      phase = 'running';
      sawWork = false;
    } catch (e) {
      toastError('Couldn’t start isolated reproduction', e);
    } finally {
      approving = false;
    }
  }

  function inspectVerification(item: Extract<TurnItem, { type: 'assistant_message' }>): BeforeAfterVerification | null {
    if (item.streaming || stage === 'read_only' || !packet || !investigation) return null;
    const parsed = parseBeforeAfterVerification(item.text, {
      revision: packet.revision,
      packetDigest: packet.packetDigest,
    });
    if (!parsed) return null;
    const evaluated = recordVerification(investigation, parsed, {
      executions: sessionExecutions,
    });
    const nextVer = evaluated.verification;
    const prevVer = investigation.verification;
    if (
      nextVer &&
      (prevVer?.after.output !== nextVer.after.output ||
        prevVer?.executionVerified !== nextVer.executionVerified ||
        prevVer?.unverifiedReason !== nextVer.unverifiedReason)
    ) {
      queueMicrotask(() => {
        if (investigation && investigation.packet.packetDigest === lastDigest) {
          const updated = recordVerification(investigation, parsed, {
            executions: sessionExecutions,
          });
          investigation = updated;
          if (updated.stage === 'draft_verified' && updated.verification?.executionVerified) {
            ciInvestigationTracker.markResolved(updated.packet.packetDigest, true);
          }
        }
      });
    }
    return nextVer ?? parsed;
  }

  function toggleResolved(): void {
    if (!packet) return;
    ciInvestigationTracker.markResolved(packet.packetDigest, !isResolved);
  }

  function openInIde(): void {
    if (repo && sessionId) openIdeThread(repo.path, sessionId);
  }
</script>

{#snippet consentLead()}
  {#if packet}
    <div class="consent" data-testid="{testidPrefix}-consent">
      {#if consentCopy}
        <p>{consentCopy}</p>
      {:else}
        <p>
          The agent starts in <strong>read-only mode</strong> pinned to exact revision
          <span class="mono" dir="ltr">{shortRevision(packet.revision)}</span>.
          It receives the failing {packet.provider === 'github_actions' ? 'step’s' : 'stage’s'} log tail,
          {packet.annotations.length ? `${plural(packet.annotations.length, 'annotation')}, ` : ''}
          {packet.failedTests.length ? `${plural(packet.failedTests.length, 'failed test')}, ` : ''}
          the step list{packet.workflowFileIncluded && packet.workflowPath ? `, and ${packet.workflowPath}` : ''}.
          Otto redacts secrets before sending{packet.redactedCount ? ` (${plural(packet.redactedCount, 'secret')} redacted)` : ''}.
          Nothing is edited, pushed, or published without your explicit approval.
        </p>
      {/if}
      {#if missingFileHint}
        <p class="hint" data-testid="{testidPrefix}-nofile">
          <Icon name="info" size={12} /> {missingFileHint}
        </p>
      {/if}
      <details>
        <summary>Show what the agent receives</summary>
        <pre class="mono prompt" data-testid="{testidPrefix}-prompt">{prompt}</pre>
      </details>
    </div>
  {/if}
{/snippet}

{#snippet assistantFooter(item: Extract<TurnItem, { type: 'assistant_message' }>)}
  {@const parsed = inspectVerification(item)}
  {#if parsed}
    <div class="verify-card" data-testid="{testidPrefix}-verification">
      <div class="verify-head">
        <span class="verify-title">Before / After test verification</span>
        <Badge
          tone={parsed.executionVerified ? 'ok' : 'warn'}
          variant="outline"
          label={parsed.executionVerified ? 'Verified · PR unpublished' : 'Unverified · awaiting execution proof'}
        />
      </div>
      {#if !parsed.executionVerified}
        <div class="verify-draft">
          {parsed.unverifiedReason ?? 'Requires isolated worktree verification and recorded Before/After command executions in the approved checkout.'}
        </div>
      {/if}
      <div class="verify-grid">
        <div class="verify-col">
          <div class="verify-row">
            <span>Before</span>
            <Badge
              tone={parsed.before.status === 'failed' ? 'bad' : parsed.before.status === 'passed' ? 'ok' : 'neutral'}
              label={parsed.before.exitCode !== undefined ? `${parsed.before.status} (exit ${parsed.before.exitCode})` : parsed.before.status}
            />
          </div>
          <pre class="mono verify-out" dir="ltr">{parsed.before.output}</pre>
        </div>
        <div class="verify-col">
          <div class="verify-row">
            <span>After</span>
            <Badge
              tone={parsed.after.status === 'passed' ? 'ok' : parsed.after.status === 'failed' ? 'bad' : 'neutral'}
              label={parsed.after.exitCode !== undefined ? `${parsed.after.status} (exit ${parsed.after.exitCode})` : parsed.after.status}
            />
          </div>
          <pre class="mono verify-out" dir="ltr">{parsed.after.output}</pre>
        </div>
      </div>
      {#if parsed.draftPrTitle}
        <div class="verify-draft">
          <strong>Draft PR (unpublished):</strong> {parsed.draftPrTitle}
        </div>
      {/if}
    </div>
  {/if}
{/snippet}

{#snippet foot()}
  <div class="foot" data-testid="{testidPrefix}-footer">
    {#if stage === 'read_only'}
      <div class="gate">
        <button
          type="button"
          class="btn small primary"
          disabled={!reproCheck.allowed || approving || !embedHandle}
          onclick={() => void requestIsolatedRepro()}
          data-testid="{testidPrefix}-approve-repro"
        >
          <Icon name="shield" size={12} />Approve isolated repro & draft…
        </button>
        {#if !reproCheck.allowed && reproCheck.reason}
          <span class="hint">{reproCheck.reason}</span>
        {:else}
          <span class="hint">Creates a detached worktree at {shortRevision(packet?.revision)}, runs before/after tests, and leaves the PR unpublished.</span>
        {/if}
      </div>
    {:else}
      <div class="gate">
        <Badge
          tone={investigation?.isolation?.verified ? 'ok' : 'warn'}
          variant="outline"
          label={investigation?.isolation?.worktreePath ? `Isolated worktree · PR unpublished` : 'PR unpublished'}
        />
        {#if verification}
          <Badge tone={verification.before.status === 'failed' ? 'bad' : 'neutral'} label="Before: {verification.before.status}" />
          <Badge tone={verification.after.status === 'passed' ? 'ok' : 'warn'} label="After: {verification.after.status}" />
        {/if}
        <button type="button" class="btn small ghost" onclick={toggleResolved} data-testid="{testidPrefix}-resolve">
          {isResolved ? 'Reopen investigation' : 'Mark resolved'}
        </button>
      </div>
    {/if}
    {#if repo}
      <div class="ide-row">
        <button type="button" class="btn small ghost" onclick={openInIde} data-testid="{testidPrefix}-ide">
          <Icon name="code" size={12} />Open in IDE
        </button>
        <span class="hint">{ideFooterHint ?? `Inspect and apply the unpublished draft diff in ${repo.name}.`}</span>
      </div>
    {/if}
  </div>
{/snippet}

<DetailPane
  module="ci"
  legacy={{ w: paneLegacyKey }}
  pane="diagnose"
  {title}
  open
  {onclose}
  {maximized}
  footer={sessionId ? foot : undefined}
  testid={testidPrefix}
>
  {#snippet action()}
    {#if sessionId}
      <span class="phase {phase}">{phase === 'running' ? 'Running' : phase === 'finished' ? 'Finished' : ''}</span>
    {/if}
  {/snippet}

  {#if packet && !error}
    <div class="evidence-bar" data-testid="{testidPrefix}-evidence">
      <Badge tone={stageBadge.tone} label={stageBadge.label} testid="{testidPrefix}-stage" />
      {#if packet.revision}
        <span class="ev-chip mono" dir="ltr" title="Pinned revision {packet.revision}">
          <Icon name="branch" size={12} />{shortRevision(packet.revision)}
          <button
            type="button"
            class="icon-btn"
            onclick={() => void copyWithToast(packet.revision!, 'commit SHA')}
            aria-label="Copy pinned revision SHA"
            title="Copy pinned revision SHA {packet.revision}"
          >
            <Icon name="copy" size={12} />
          </button>
        </span>
      {/if}
      {#if packet.failedStep}
        <span class="ev-meta" title="Failed {packet.provider === 'github_actions' ? 'step' : 'stage'}: {packet.failedStep}">
          {packet.failedStep}
        </span>
      {/if}
      <span class="ev-meta mono" dir="ltr" title="Immutable evidence packet digest {packet.packetDigest}">
        #{shortDigest(packet.packetDigest)}
      </span>
      {#if packet.redactedCount > 0}
        <Badge tone="neutral" variant="outline" label="{plural(packet.redactedCount, 'secret')} redacted" />
      {/if}
    </div>
  {/if}

  <div class="body">
    {#if error}
      <LoadState what={loadWhat} errorTitle="Couldn’t prepare the investigation" {error} empty {onretry} variant="panel" />
    {:else if loading || !prompt}
      <LoadState what={loadWhat} loading empty variant="panel" />
    {:else if ThreadView.error}
      <LoadState what="the thread" error={ThreadView.error} empty onretry={() => ThreadView.retry()} variant="panel" />
    {:else if ThreadView.component}
      <ThreadView.component
        {sessionId}
        {workspaceId}
        {draft}
        compact
        accessModeOverride={stage === 'read_only' ? 'approval-required' : undefined}
        onhandle={(h) => (embedHandle = h)}
        onstatus={status}
        {assistantFooter}
        onmaximize={() => (maximized = !maximized)}
        ondetach={(id) => {
          onclose();
          openInThreads(id);
        }}
      />
    {:else}
      <LoadState what="the thread" loading empty variant="panel" />
    {/if}
  </div>
</DetailPane>

<style>
  .evidence-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 8px;
    padding-block: 6px;
    padding-inline: 12px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .ev-chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--text);
  }
  .ev-meta {
    color: var(--text-dim);
    max-inline-size: 20ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .consent p {
    margin-block: 0 8px;
    margin-inline: 0;
    line-height: 1.5;
  }
  .consent summary {
    cursor: pointer;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .prompt {
    margin-block: 6px 0;
    margin-inline: 0;
    max-block-size: 40vh;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: var(--fs-xs);
    padding-block: 6px;
    padding-inline: 8px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
  }
  .hint {
    display: flex;
    align-items: flex-start;
    gap: 4px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .body {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .body > :global(*) {
    flex: 1;
    min-block-size: 0;
  }
  .foot {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-block: 8px;
    min-inline-size: 0;
  }
  .gate,
  .ide-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px 10px;
    min-inline-size: 0;
  }
  .phase {
    flex: none;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .phase.finished {
    color: var(--success);
  }
  .verify-card {
    margin-block-start: 8px;
    padding-block: 8px;
    padding-inline: 10px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .verify-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .verify-title {
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .verify-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 8px;
  }
  .verify-col {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
  }
  .verify-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .verify-out {
    margin: 0;
    padding-block: 6px;
    padding-inline: 8px;
    max-block-size: 160px;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: var(--fs-xs);
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    background: var(--surface);
  }
  .verify-draft {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
</style>
