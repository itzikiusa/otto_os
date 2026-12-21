<script lang="ts">
  // Remote SSH unsaved-draft recovery & host-identity verification modal (OT-16.26).
  // Verifies SSH host-key fingerprint FIRST, hard-blocks remote writes on mismatch
  // or unverified identity, compares Base vs Unsaved Local Draft vs Current Remote File,
  // and offers explicit zero-overwrite merge/recovery choices.
  import { untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Tabs, { type TabItem } from '../../../lib/components/Tabs.svelte';
  import { plural } from '../../../lib/plural';
  import { ide, ideBasename } from '../ideStore.svelte';
  import { ideRemoteRecovery } from '../store/ideRemoteRecoveryState.svelte';
  import type { RemoteRecoveryAction, RemoteRecoveryPlan } from '../store/ideRemoteRecovery';

  type ViewTab = 'compare' | 'merged' | 'versions';

  interface Props {
    open?: boolean;
    onclose?: () => void;
  }

  let { open, onclose }: Props = $props();

  const isOpen = $derived(open === undefined ? ideRemoteRecovery.modalOpen : open);
  const plans = $derived(ideRemoteRecovery.plans);
  const plan = $derived<RemoteRecoveryPlan | null>(ideRemoteRecovery.activePlan);

  let viewTab = $state<ViewTab>('compare');
  let resolvedDraft = $state('');
  let lastPlanKey = '';
  let actionError = $state<string | null>(null);

  $effect(() => {
    const cur = plan;
    if (!cur) return;
    const key = `${cur.draft.key}:${cur.remoteSha256}:${cur.hostVerification.observed}`;
    if (key !== lastPlanKey) {
      lastPlanKey = key;
      untrack(() => {
        resolvedDraft = cur.merge.mergedText;
        viewTab = cur.hostVerification.ok && cur.merge.kind === 'conflict' ? 'merged' : 'compare';
        actionError = null;
      });
    }
  });

  const tabs = $derived<readonly TabItem<ViewTab>[]>([
    {
      id: 'compare',
      label: '3-way comparison',
      icon: 'columns',
      testid: 'ide-remote-rec-tab-compare',
    },
    {
      id: 'merged',
      label: 'Merged buffer',
      icon: 'merge',
      count: plan && plan.merge.conflicts.length > 0 ? plan.merge.conflicts.length : undefined,
      testid: 'ide-remote-rec-tab-merged',
    },
    {
      id: 'versions',
      label: 'All 3 versions',
      icon: 'file',
      testid: 'ide-remote-rec-tab-versions',
    },
  ]);

  const hasConflictMarkers = $derived(
    /^<{7} |^\|{7} |^={7}$|^>{7} /m.test(resolvedDraft),
  );

  function close(): void {
    ideRemoteRecovery.closeModal();
    onclose?.();
  }

  function runAction(action: RemoteRecoveryAction): void {
    const cur = plan;
    if (!cur) return;
    actionError = null;
    try {
      ideRemoteRecovery.applyPlanResolution(
        ide,
        cur,
        action,
        action === 'keep_resolved' ? resolvedDraft : undefined,
      );
      if (!ideRemoteRecovery.modalOpen) onclose?.();
    } catch (e) {
      actionError = e instanceof Error ? e.message : 'Action blocked until host identity is verified.';
    }
  }

  function countLines(text: string): number {
    if (!text) return 0;
    return text.split('\n').length;
  }

  const verdictLabel = $derived.by((): string => {
    if (!plan) return '';
    switch (plan.verdict) {
      case 'host_mismatch_blocked':
        return 'Host identity mismatch — remote writes blocked';
      case 'host_unverified_blocked':
        return 'Host identity unverified — remote writes blocked';
      case 'identical':
        return 'Remote file matches your unsaved local draft';
      case 'remote_unchanged':
        return 'Remote file did not change while disconnected';
      case 'clean_merge':
        return 'Non-overlapping changes ready for clean 3-way merge';
      case 'conflict':
        return `${plural(plan.merge.conflicts.length, 'overlapping conflict')} between local draft and remote file`;
    }
  });
</script>

{#if isOpen && plan}
  <Modal
    title={`Recover remote SSH changes · ${ideBasename(plan.draft.remotePath)}`}
    width={960}
    onclose={close}
  >
    <div class="rrm-root" data-testid="ide-remote-recovery-modal">
      {#if plans.length > 1}
        <div class="rrm-file-strip" role="group" aria-label="Remote files awaiting recovery">
          {#each plans as item, idx (item.draft.key)}
            <button
              type="button"
              class="rrm-file-btn"
              class:is-active={idx === ideRemoteRecovery.activePlanIndex}
              aria-pressed={idx === ideRemoteRecovery.activePlanIndex}
              onclick={() => (ideRemoteRecovery.activePlanIndex = idx)}
            >
              <Icon name="file" size={12} />
              <span class="mono" dir="ltr">{ideBasename(item.draft.remotePath)}</span>
            </button>
          {/each}
        </div>
      {/if}

      <!-- Step 1: Host identity verification (ALWAYS first, hard-blocking on mismatch/unverified) -->
      <section
        class="rrm-host-card"
        class:is-verified={plan.hostVerification.ok}
        class:is-blocked={!plan.hostVerification.ok}
        aria-label="SSH host identity verification"
        data-testid="ide-remote-host-verification"
        data-status={plan.hostVerification.status}
      >
        <div class="rrm-host-head">
          <span class="rrm-host-icon">
            <Icon name={plan.hostVerification.ok ? 'shield' : 'shieldOff'} size={16} />
          </span>
          <div class="rrm-host-copy">
            <div class="rrm-host-title-row">
              <strong class="rrm-host-title">
                {plan.hostVerification.ok
                  ? `Host identity verified · ${plan.draft.connectionName}`
                  : plan.hostVerification.status === 'mismatch'
                    ? `Host identity mismatch · ${plan.draft.connectionName}`
                    : `Host identity unverified · ${plan.draft.connectionName}`}
              </strong>
              <Badge
                tone={plan.hostVerification.ok ? 'ok' : 'bad'}
                dot
                label={plan.hostVerification.ok ? 'Verified' : 'Writes blocked'}
              />
            </div>
            <p
              class="rrm-host-reason"
              use:announceShown={{ text: plan.hostVerification.reason, assertive: !plan.hostVerification.ok }}
            >
              {plan.hostVerification.reason}
            </p>
          </div>
        </div>

        <div class="rrm-fp-grid">
          <div class="rrm-fp-box">
            <span class="rrm-fp-lbl">Expected host key (before disconnect)</span>
            <code class="rrm-fp-val mono" dir="ltr">
              {plan.hostVerification.expected || '(none pinned)'}
            </code>
          </div>
          <div class="rrm-fp-box">
            <span class="rrm-fp-lbl">Observed host key (on reconnect)</span>
            <code class="rrm-fp-val mono" dir="ltr">
              {plan.hostVerification.observed || '(missing)'}
            </code>
          </div>
        </div>
      </section>

      <!-- Path & 3-way summary bar -->
      <div class="rrm-meta-bar">
        <div class="rrm-path-wrap">
          <Icon name="server" size={13} />
          <code class="rrm-path mono" dir="ltr">{plan.draft.remotePath}</code>
        </div>
        <div class="rrm-stats">
          <Badge
            tone={plan.hostVerification.blocked ? 'bad' : plan.merge.kind === 'clean' ? 'info' : 'warn'}
            variant="outline"
            label={verdictLabel}
          />
          <button
            type="button"
            class="btn small ghost"
            onclick={() => void copyWithToast(plan.draft.unsavedLocalText, 'Local draft')}
            data-testid="ide-remote-rec-copy-local"
          >
            <Icon name="copy" size={12} />
            Copy local draft
          </button>
        </div>
      </div>

      <!-- Step 2: 3-way comparison tabs -->
      <Tabs
        size="s"
        label="Recovery comparison views"
        idBase="ide-rrm"
        {tabs}
        value={viewTab}
        onchange={(id) => (viewTab = id)}
      />

      {#if viewTab === 'compare'}
        <div class="rrm-diff-grid" role="tabpanel" id="ide-rrm-panel-compare" aria-labelledby="ide-rrm-tab-compare">
          <div class="rrm-diff-card">
            <div class="rrm-card-head">
              <span>Unsaved local draft vs Base</span>
              <span class="rrm-delta mono" dir="ltr">
                +{plan.diffBaseVsLocal.added} / -{plan.diffBaseVsLocal.removed}
              </span>
            </div>
            <div class="rrm-code-scroll mono" dir="ltr">
              {#each plan.diffBaseVsLocal.ops as op, i (i)}
                <div class="rrm-line" class:is-add={op.op === 'insert'} class:is-del={op.op === 'delete'}>
                  <span class="rrm-sigil">{op.op === 'insert' ? '+' : op.op === 'delete' ? '-' : ' '}</span>
                  <span class="rrm-text">{op.line || ' '}</span>
                </div>
              {/each}
            </div>
          </div>

          <div class="rrm-diff-card">
            <div class="rrm-card-head">
              <span>Current remote file vs Base</span>
              <span class="rrm-delta mono" dir="ltr">
                +{plan.diffBaseVsRemote.added} / -{plan.diffBaseVsRemote.removed}
              </span>
            </div>
            <div class="rrm-code-scroll mono" dir="ltr">
              {#each plan.diffBaseVsRemote.ops as op, i (i)}
                <div class="rrm-line" class:is-add={op.op === 'insert'} class:is-del={op.op === 'delete'}>
                  <span class="rrm-sigil">{op.op === 'insert' ? '+' : op.op === 'delete' ? '-' : ' '}</span>
                  <span class="rrm-text">{op.line || ' '}</span>
                </div>
              {/each}
            </div>
          </div>
        </div>
      {:else if viewTab === 'merged'}
        <div class="rrm-merge-pane" role="tabpanel" id="ide-rrm-panel-merged" aria-labelledby="ide-rrm-tab-merged">
          <div class="rrm-merge-head">
            <span class="rrm-merge-note">
              {#if !plan.hostVerification.ok}
                Read-only preview while host identity is blocked.
              {:else if plan.merge.kind === 'clean'}
                Clean 3-way merge preview — loading this updates your local editor buffer only; nothing is uploaded until you save.
              {:else}
                Resolve conflict markers below, then click Keep resolved buffer (nothing is uploaded until you explicitly save).
              {/if}
            </span>
            {#if hasConflictMarkers}
              <Badge tone="warn" label="Contains conflict markers" />
            {/if}
          </div>
          <textarea
            class="rrm-editor mono"
            dir="ltr"
            aria-label="Merged remote recovery buffer"
            readonly={!plan.hostVerification.ok}
            bind:value={resolvedDraft}
            data-testid="ide-remote-rec-merge-editor"
          ></textarea>
        </div>
      {:else}
        <div class="rrm-three-cols" role="tabpanel" id="ide-rrm-panel-versions" aria-labelledby="ide-rrm-tab-versions">
          <div class="rrm-diff-card">
            <div class="rrm-card-head">
              <span>Base (before disconnect)</span>
              <span class="rrm-delta mono" dir="ltr">{plural(countLines(plan.draft.baseText), 'line')}</span>
            </div>
            <pre class="rrm-pre mono" dir="ltr">{plan.draft.baseText}</pre>
          </div>
          <div class="rrm-diff-card">
            <div class="rrm-card-head">
              <span>Unsaved local draft</span>
              <span class="rrm-delta mono" dir="ltr">{plural(countLines(plan.draft.unsavedLocalText), 'line')}</span>
            </div>
            <pre class="rrm-pre mono" dir="ltr">{plan.draft.unsavedLocalText}</pre>
          </div>
          <div class="rrm-diff-card">
            <div class="rrm-card-head">
              <span>Current remote file</span>
              <span class="rrm-delta mono" dir="ltr">{plural(countLines(plan.remoteContent), 'line')}</span>
            </div>
            <pre class="rrm-pre mono" dir="ltr">{plan.remoteContent}</pre>
          </div>
        </div>
      {/if}

      {#if actionError}
        <p class="rrm-error" use:announceShown={{ text: actionError, assertive: true }}>{actionError}</p>
      {/if}
    </div>

    {#snippet footer()}
      <span class="rrm-footer-hint">
        Nothing is written to the remote server until you explicitly save.
      </span>
      <button
        type="button"
        class="btn ghost"
        onclick={() => runAction('cancel_keep_local')}
        data-testid="ide-remote-rec-cancel"
      >
        Cancel (keep local draft)
      </button>
      <button
        type="button"
        class="btn"
        disabled={!plan.canAdoptRemote}
        onclick={() => runAction('adopt_remote_with_backup')}
        data-testid="ide-remote-rec-adopt-remote"
      >
        Adopt remote (keep backup)
      </button>
      <button
        type="button"
        class="btn"
        disabled={!plan.canWriteRemote}
        onclick={() => runAction('keep_resolved')}
        data-testid="ide-remote-rec-keep-resolved"
      >
        Keep resolved buffer
      </button>
      {#if plan.canMergeClean}
        <button
          type="button"
          class="btn primary"
          onclick={() => runAction('merge_clean')}
          data-testid="ide-remote-rec-merge-clean"
        >
          <Icon name="merge" size={13} />
          Merge clean changes
        </button>
      {/if}
    {/snippet}
  </Modal>
{/if}

<style>
  .rrm-root {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    min-inline-size: 0;
  }
  .rrm-file-strip {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .rrm-file-btn {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text-dim);
    font-size: var(--fs-xs);
    cursor: pointer;
    transition: background var(--dur-fast) var(--ease-out);
  }
  .rrm-file-btn:hover {
    background: var(--hover);
    color: var(--text);
  }
  .rrm-file-btn.is-active {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--accent-text);
  }
  .rrm-host-card {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding: var(--sp-5);
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
  }
  .rrm-host-card.is-verified {
    background: var(--success-soft);
    border-color: var(--success);
  }
  .rrm-host-card.is-blocked {
    background: var(--danger-soft);
    border-color: var(--danger);
  }
  .rrm-host-head {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
  }
  .rrm-host-icon {
    display: inline-flex;
    flex-shrink: 0;
    margin-block-start: var(--sp-1);
  }
  .rrm-host-card.is-verified .rrm-host-icon {
    color: var(--success);
  }
  .rrm-host-card.is-blocked .rrm-host-icon {
    color: var(--danger);
  }
  .rrm-host-copy {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  .rrm-host-title-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
  }
  .rrm-host-title {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .rrm-host-reason {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .rrm-fp-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--sp-3);
  }
  .rrm-fp-box {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border-radius: var(--radius-s);
    background: var(--surface);
    border: 1px solid var(--border);
    min-inline-size: 0;
  }
  .rrm-fp-lbl {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .rrm-fp-val {
    font-size: var(--fs-xs);
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rrm-meta-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    border: 1px solid var(--border);
  }
  .rrm-path-wrap {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
    color: var(--text-dim);
  }
  .rrm-path {
    font-size: var(--fs-xs);
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .rrm-stats {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .rrm-diff-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .rrm-three-cols {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .rrm-diff-card {
    display: flex;
    flex-direction: column;
    min-inline-size: 0;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface-2);
    overflow: hidden;
  }
  .rrm-card-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-4);
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--fs-xs);
    font-weight: 500;
    color: var(--text);
  }
  .rrm-delta {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .rrm-code-scroll,
  .rrm-pre {
    margin: 0;
    padding: var(--sp-3);
    max-block-size: 280px;
    overflow: auto;
    font-size: var(--fs-xs);
    line-height: 1.45;
    color: var(--text);
    background: var(--surface);
  }
  .rrm-line {
    display: flex;
    gap: var(--sp-2);
    padding-inline: var(--sp-2);
    border-radius: var(--radius-s);
    white-space: pre;
  }
  .rrm-line.is-add {
    background: var(--success-soft);
    color: var(--success);
  }
  .rrm-line.is-del {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .rrm-sigil {
    flex-shrink: 0;
    user-select: none;
  }
  .rrm-text {
    min-inline-size: 0;
  }
  .rrm-merge-pane {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .rrm-merge-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .rrm-merge-note {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .rrm-editor {
    inline-size: 100%;
    min-block-size: 260px;
    padding: var(--sp-4);
    border-radius: var(--radius-m);
    border: 1px solid var(--control-border);
    background: var(--surface-2);
    color: var(--text);
    font-size: var(--fs-xs);
    line-height: 1.5;
    resize: vertical;
  }
  .rrm-error {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .rrm-footer-hint {
    margin-inline-end: auto;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  @media (max-width: 640px) {
    .rrm-fp-grid,
    .rrm-diff-grid,
    .rrm-three-cols {
      grid-template-columns: 1fr;
    }
  }
</style>
