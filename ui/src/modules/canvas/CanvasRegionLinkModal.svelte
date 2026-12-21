<script lang="ts">
  // OT-34.25: Link a selected Canvas region to a specific review discussion.
  // Seeds from the live board selection & actual scene revision, persists
  // committed links via the daemon, navigates to a reopened link's region, and
  // leaves committed links + working board untouched on Cancel.
  import { untrack } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { copyTextOrThrow, copyWithToast } from '../../lib/clipboard';
  import { loadErrorText } from '../../lib/loadError';
  import { toasts } from '../../lib/toast.svelte';
  import {
    toCreateRegionLinkPayload,
    type CanvasRegionBounds,
    type CanvasRegionDiscussionLink,
    type CreateRegionLinkDraft,
  } from './canvasOps';

  interface Props {
    sceneId: string;
    versionSeq: number;
    initialRegion?: CanvasRegionBounds | null;
    initialNodeIds?: readonly string[];
    existingLinks?: readonly CanvasRegionDiscussionLink[];
    loadingLinks?: boolean;
    onlink: (draft: CreateRegionLinkDraft) => Promise<CanvasRegionDiscussionLink>;
    ondelete?: (linkId: string) => Promise<void>;
    onfocus?: (link: CanvasRegionDiscussionLink) => void;
    onclose: () => void;
  }
  let {
    sceneId,
    versionSeq,
    initialRegion = null,
    initialNodeIds = [],
    existingLinks = [],
    loadingLinks = false,
    onlink,
    ondelete,
    onfocus,
    onclose,
  }: Props = $props();

  const hasLiveSelection = $derived(initialRegion !== null);
  let discussionId = $state('');
  let discussionTitle = $state('');
  let note = $state('');
  let x = $state(untrack(() => Math.round(initialRegion?.x ?? 0)));
  let y = $state(untrack(() => Math.round(initialRegion?.y ?? 0)));
  let width = $state(untrack(() => Math.max(1, Math.round(initialRegion?.width ?? 320))));
  let height = $state(untrack(() => Math.max(1, Math.round(initialRegion?.height ?? 200))));
  let saving = $state(false);
  let deletingId = $state<string | null>(null);
  let error = $state<string | null>(null);

  async function submit(): Promise<void> {
    if (saving) return;
    error = null;
    try {
      const draft: CreateRegionLinkDraft = {
        versionSeq,
        discussionId,
        discussionTitle: discussionTitle || discussionId,
        region: { x, y, width, height },
        nodeIds: [...initialNodeIds],
        note,
      };
      // Validate client-side before sending.
      toCreateRegionLinkPayload(draft);
      saving = true;
      const saved = await onlink(draft);
      try {
        await copyTextOrThrow(saved.deepLinkUri);
        toasts.success('Region linked to discussion', `v${saved.versionSeq} · copied deep link to clipboard.`);
      } catch {
        toasts.success('Region linked to discussion', saved.deepLinkUri);
      }
      onclose();
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      saving = false;
    }
  }

  async function removeLink(linkId: string): Promise<void> {
    if (!ondelete || deletingId) return;
    deletingId = linkId;
    error = null;
    try {
      await ondelete(linkId);
      toasts.info('Region link removed');
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      deletingId = null;
    }
  }

  async function copyUri(uri: string): Promise<void> {
    await copyWithToast(uri, 'deep link');
  }
</script>

<Modal title="Link selected region to discussion" width={540} {onclose}>
  <form
    class="rl"
    onsubmit={(e) => {
      e.preventDefault();
      void submit();
    }}
    data-testid="canvas-region-link-modal"
  >
    <div class="meta-bar" data-testid="canvas-region-link-meta">
      <Badge tone="neutral" variant="outline"><span class="mono">Scene {sceneId.slice(0, 8)} · v{versionSeq}</span></Badge>
      {#if hasLiveSelection}
        <Badge tone="ok" variant="outline">
          <Icon name="check" size={12} />
          From selection{#if initialNodeIds.length > 0} ({initialNodeIds.length} {initialNodeIds.length === 1 ? 'node' : 'nodes'}){/if}
        </Badge>
      {:else}
        <Badge tone="neutral" variant="outline">No canvas selection — enter region bounds</Badge>
      {/if}
    </div>

    <div class="field">
      <label for="rl-disc-id">Review discussion ID</label>
      <input
        id="rl-disc-id"
        dir="ltr"
        class="input"
        bind:value={discussionId}
        disabled={saving}
        placeholder="disc-104 or PR#42-comment-8"
        required
      />
    </div>
    <div class="field">
      <label for="rl-disc-title">Discussion title</label>
      <input
        id="rl-disc-title"
        dir="auto"
        class="input"
        bind:value={discussionTitle}
        disabled={saving}
        placeholder="Retry backoff architecture decision"
      />
    </div>
    <div class="coords">
      <label>X <input class="input mono" type="number" bind:value={x} disabled={saving} /></label>
      <label>Y <input class="input mono" type="number" bind:value={y} disabled={saving} /></label>
      <label>W <input class="input mono" type="number" min="1" bind:value={width} disabled={saving} /></label>
      <label>H <input class="input mono" type="number" min="1" bind:value={height} disabled={saving} /></label>
    </div>
    <div class="field">
      <label for="rl-note">Note (optional)</label>
      <input
        id="rl-note"
        dir="auto"
        class="input"
        bind:value={note}
        disabled={saving}
        placeholder="Context for reviewers opening this region"
      />
    </div>
    {#if error}
      <p class="err" use:announceShown={{ text: error, assertive: true }}><Icon name="warning" size={12} /> {error}</p>
    {/if}

    {#if loadingLinks}
      <LoadState what="linked regions" loading={true} variant="compact" />
    {:else if existingLinks.length > 0}
      <div class="existing" data-testid="canvas-region-link-list">
        <span class="sub">Linked regions ({existingLinks.length})</span>
        <ul>
          {#each existingLinks as item (item.linkId)}
            <li>
              <div class="item-main">
                <span class="mono ver">v{item.versionSeq}</span>
                <strong>{item.discussionTitle}</strong>
                <span class="mono dim uri" title={item.deepLinkUri}>{item.deepLinkUri}</span>
              </div>
              <div class="item-acts">
                {#if onfocus}
                  <button
                    type="button"
                    class="btn xs ghost"
                    onclick={() => onfocus?.(item)}
                    title="Navigate to this linked region on the canvas"
                    data-testid="canvas-region-link-focus"
                  >
                    <Icon name="search" size={12} /> Focus
                  </button>
                {/if}
                <button
                  type="button"
                  class="btn xs ghost"
                  onclick={() => void copyUri(item.deepLinkUri)}
                  aria-label="Copy versioned deep link URI"
                  title="Copy versioned deep link URI"
                >
                  <Icon name="copy" size={12} />
                </button>
                {#if ondelete}
                  <button
                    type="button"
                    class="btn xs ghost"
                    disabled={deletingId === item.linkId}
                    onclick={() => void removeLink(item.linkId)}
                    aria-label="Remove region link"
                    title="Remove region link"
                  >
                    <Icon name="x" size={12} />
                  </button>
                {/if}
              </div>
            </li>
          {/each}
        </ul>
      </div>
    {/if}
  </form>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose} disabled={saving} data-testid="canvas-region-link-cancel">Cancel</button>
    <button
      type="button"
      class="btn primary"
      disabled={saving || !discussionId.trim()}
      onclick={() => void submit()}
      data-testid="canvas-region-link-save"
    >
      {saving ? 'Linking…' : `Link v${versionSeq} region`}
    </button>
  {/snippet}
</Modal>

<style>
  .rl {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .meta-bar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field label,
  .sub {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .coords {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    gap: 8px;
  }
  .coords label {
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .err {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 10px;
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-xs);
  }
  .existing ul {
    margin: 6px 0 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: var(--fs-xs);
  }
  .existing li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding-block: 6px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .item-main {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    flex: 1;
    flex-wrap: wrap;
  }
  .item-acts {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    flex: none;
  }
  .ver {
    padding-block: 2px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    color: var(--info);
  }
  .uri {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-inline-size: 260px;
  }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    margin: 0;
  }
</style>
