<script lang="ts">
  // The impact preview (proposal §3.3 + OT-34.02): before a token change is saved,
  // show what changes, which designs see it, reviewable per-artifact exceptions
  // (`approved_exception`), and approval requirements for changed versions.
  import type { BrandTokenChange, Id } from '../../../lib/api/types';
  import Badge from '../../../lib/components/Badge.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import StudioBadge from '../StudioBadge.svelte';
  import { openArtifact } from '../nav';
  import { studioInfo } from '../model';
  import { normalizeHex } from './tokens';
  import { deleteBrandException, setBrandException } from './api';
  import {
    propagationBadge,
    summarizePropagationCounts,
    type ExtendedBrandConsumer,
    type ExtendedBrandImpactResp,
  } from './propagation';

  interface Props {
    kitId?: Id;
    impact: ExtendedBrandImpactResp | null;
    loading: boolean;
    error: string | null;
    nextSeq: number;
    approvedSeq: number | null;
    canSave: boolean;
    saving: boolean;
    propagating?: boolean;
    onclose: () => void;
    onsave: () => void;
    onpropagate?: () => void;
    onretry: () => void;
    onrefresh?: () => void;
  }
  let {
    kitId,
    impact,
    loading,
    error,
    nextSeq,
    approvedSeq,
    canSave,
    saving,
    propagating = false,
    onclose,
    onsave,
    onpropagate,
    onretry,
    onrefresh,
  }: Props = $props();

  const affected = $derived(impact?.consumers.filter((c) => c.affected.length > 0) ?? []);
  const untouched = $derived(impact ? impact.artifact_count - affected.length : 0);
  const impactReady = $derived(!!impact && !loading && !error);
  const planCounts = $derived(summarizePropagationCounts(impact));
  let busyExceptionId = $state<string | null>(null);

  function isColor(ch: BrandTokenChange): boolean {
    return ch.token.startsWith('color.');
  }

  async function toggleException(c: ExtendedBrandConsumer): Promise<void> {
    if (!kitId || !canSave || busyExceptionId) return;
    const aid = c.artifact.id;
    if (c.approved_exception) {
      busyExceptionId = aid;
      try {
        await deleteBrandException(kitId, aid);
        toasts.info('Exception removed', `${c.artifact.title} will receive brand updates again.`);
        onrefresh?.();
      } catch (e) {
        toastError('Couldn’t remove the exception', e);
      } finally {
        busyExceptionId = null;
      }
      return;
    }
    const reason = await confirmer.promptText(
      `Explain why "${c.artifact.title}" intentionally overrides ${c.affected.join(', ')}.`,
      {
        title: 'Keep brand override (Exception)',
        confirmLabel: 'Approve exception',
        placeholder: 'e.g. Dark launch campaign intentionally uses custom accent',
      },
    );
    if (!reason || !reason.trim()) return;
    busyExceptionId = aid;
    try {
      await setBrandException(kitId, aid, {
        tokens: c.affected,
        reason: reason.trim(),
      });
      toasts.success('Override preserved', `Recorded approved exception for ${c.artifact.title}.`);
      onrefresh?.();
    } catch (e) {
      toastError('Couldn’t save the exception', e);
    } finally {
      busyExceptionId = null;
    }
  }
</script>

<Modal title="Impact of your changes" width={680} {onclose}>
  <div class="imp" data-testid="brand-impact-modal">
    {#if (loading || error) && !impact}
      <LoadState what="the impact preview" rows={4} {loading} {error} empty={true} {onretry} />
    {:else if impact}
      <p class="lead">
        {#if impact.changes.length === 0}
          No token changes compared with {impact.base === 'approved' ? `the approved v${impact.base_seq}` : impact.base === 'head' ? `v${impact.base_seq}` : 'the empty kit'}.
        {:else}
          {impact.changes.length} token {impact.changes.length === 1 ? 'change' : 'changes'} compared with
          {impact.base === 'approved' ? `the approved v${impact.base_seq}` : impact.base === 'head' ? `v${impact.base_seq} (nothing approved yet)` : 'the empty kit'}
          {impact.changes.length === 1 ? 'reaches' : 'reach'} <b>{impact.affected_count} {impact.affected_count === 1 ? 'design' : 'designs'}</b> in
          <b>{impact.affected_studio_count} {impact.affected_studio_count === 1 ? 'studio' : 'studios'}</b>.
        {/if}
      </p>

      {#if impact.changes.length > 0 && affected.length > 0}
        <div class="plan-bar" aria-label="Propagation summary">
          <Badge tone="accent" label="{planCounts.toPropagate} to update · approval required" />
          {#if planCounts.preservedExceptions > 0}
            <Badge tone="ok" label="{planCounts.preservedExceptions} {planCounts.preservedExceptions === 1 ? 'override' : 'overrides'} preserved" />
          {/if}
          {#if planCounts.pinned > 0}
            <Badge tone="warn" label="{planCounts.pinned} pinned" />
          {/if}
        </div>
      {/if}

      {#if impact.changes.length}
        <ul class="changes" aria-label="Token changes">
          {#each impact.changes as ch (ch.token)}
            <li>
              <span class="mono tok">{ch.token}</span>
              <span class="kind {ch.change}">{ch.change}</span>
              <span class="vals mono">
                {#if isColor(ch) && ch.before && normalizeHex(ch.before)}<i class="sw" style:background={ch.before}></i>{/if}
                <span class:gone={!ch.before}>{ch.before ?? '—'}</span>
                <Icon name="chevronRight" size={12} />
                {#if isColor(ch) && ch.after && normalizeHex(ch.after)}<i class="sw" style:background={ch.after}></i>{/if}
                <span class:gone={!ch.after}>{ch.after ?? 'removed'}</span>
              </span>
            </li>
          {/each}
        </ul>
      {/if}

      {#if impact.affected_by_studio.length}
        <div class="studios">
          {#each impact.affected_by_studio as s (s.studio)}
            <span class="chip"><StudioBadge studio={s.studio} /> {studioInfo(s.studio).name} · {s.count}</span>
          {/each}
        </div>
      {/if}

      {#if affected.length}
        <ul class="rows" aria-label="Designs that change">
          {#each affected as c (c.artifact.id)}
            {@const w = propagationBadge(c, nextSeq)}
            <li>
              <StudioBadge studio={c.artifact.studio} />
              <div class="meta-col">
                <button class="linkish t" onclick={() => openArtifact(c.artifact.id)} title="Open {c.artifact.title}">{c.artifact.title}</button>
                {#if c.approved_exception?.reason}
                  <span class="dim reason">Exception: {c.approved_exception.reason}</span>
                {/if}
              </div>
              <Badge tone={w.tone} label={w.text} />
              <span class="mono dim aff" title={c.affected.join(', ')}>{c.whole_kit ? 'whole kit' : c.affected.join(', ')}</span>
              {#if kitId && canSave && c.policy !== 'pinned'}
                <button
                  class="btn xs exc-btn"
                  disabled={busyExceptionId === c.artifact.id}
                  onclick={() => void toggleException(c)}
                  title={c.approved_exception ? 'Remove approved exception' : 'Preserve override as an approved exception'}
                >
                  {c.approved_exception ? 'Clear override' : 'Keep override'}
                </button>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
      {#if untouched > 0}
        <p class="dim">{untouched} other {untouched === 1 ? 'design uses' : 'designs use'} this kit but none of the changed tokens.</p>
      {/if}
      {#if impact.hidden_count > 0}
        <p class="dim">{impact.hidden_count} more in workspaces you can’t see.</p>
      {/if}

      {#if impact.warnings.length}
        <div class="warns" role="note">
          {#each impact.warnings as w, i (i)}
            <p><Icon name="warning" size={13} /> {w}</p>
          {/each}
        </div>
      {/if}

      <p class="note">
        <Icon name="info" size={13} />
        Saving makes v{nextSeq}. Designs that follow the approved kit keep {approvedSeq ? `v${approvedSeq}` : 'the current tokens'} until you accept v{nextSeq}.
      </p>
    {/if}
  </div>

  {#snippet footer()}
    <button class="btn" onclick={onclose} disabled={saving || propagating}>Close</button>
    <button
      class="btn"
      class:primary={!onpropagate || planCounts.toPropagate === 0}
      onclick={onsave}
      disabled={!canSave || saving || propagating || !impactReady}
      title={!impactReady ? (loading ? 'Waiting for impact check…' : 'Impact check failed — retry above before saving') : undefined}
      data-testid="brand-impact-save"
    >
      {saving ? 'Saving…' : loading ? 'Checking impact…' : `Save as v${nextSeq}`}
    </button>
    {#if onpropagate && planCounts.toPropagate > 0}
      <button
        class="btn primary"
        onclick={onpropagate}
        disabled={!canSave || saving || propagating || !impactReady}
        title="Save the kit and create review versions for affected designs while preserving approved overrides"
        data-testid="brand-impact-propagate"
      >
        {propagating ? 'Propagating…' : `Save & propagate (${planCounts.toPropagate})`}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  .imp {
    display: flex;
    flex-direction: column;
    gap: 12px;
    font-size: var(--fs-m);
  }
  .lead {
    margin: 0;
  }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
    margin: 0;
  }
  .changes,
  .rows {
    list-style: none;
    margin: 0;
    padding: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    max-height: 30vh;
    overflow-y: auto;
  }
  .changes li,
  .rows li {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 10px;
    min-width: 0;
  }
  .changes li + li,
  .rows li + li {
    border-block-start: 1px solid var(--border);
  }
  .tok {
    font-size: var(--fs-s);
    min-width: 120px;
  }
  .kind {
    font-size: var(--fs-xs);
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .kind.changed {
    background: var(--info-soft);
    color: var(--info);
  }
  .kind.added {
    background: var(--success-soft);
    color: var(--success);
  }
  .kind.removed {
    background: var(--danger-soft);
    color: var(--danger);
  }
  .vals {
    margin-inline-start: auto;
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .gone {
    color: var(--text-dim);
  }
  .sw {
    width: 14px;
    height: 14px;
    border-radius: 50%;
    border: 1px solid var(--border);
    display: inline-block;
  }
  .studios {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }
  .studios .chip {
    color: var(--text);
  }
  .plan-bar {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .meta-col {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .reason {
    font-size: var(--fs-xs);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .exc-btn {
    flex: none;
    white-space: nowrap;
  }
  .t {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: start;
  }
  .linkish {
    background: none;
    border: 0;
    padding: 0;
    font: inherit;
    color: var(--text);
    cursor: pointer;
  }
  .linkish:hover {
    color: var(--accent-text);
    text-decoration: underline;
  }
  .aff {
    font-size: var(--fs-xs);
    max-width: 140px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .warns {
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    padding: 8px 10px;
  }
  .warns p {
    margin: 0;
    display: flex;
    gap: 6px;
    align-items: flex-start;
    color: var(--warning);
    font-size: var(--fs-s);
  }
  .note {
    margin: 0;
    display: flex;
    gap: 6px;
    align-items: flex-start;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .note > :global(svg) {
    color: var(--info);
    flex: none;
    margin-block-start: 2px;
  }
  @media (max-width: 640px) {
    .aff {
      display: none;
    }
    .changes li,
    .rows li {
      flex-wrap: wrap;
    }
  }
</style>
