<script module lang="ts">
  import type { DesignArtifact as DA } from '../../lib/api/types';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  export interface CompareSide {
    artifact: DA;
    versionId: string;
  }
</script>

<script lang="ts">
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { onTabKey } from './tabKeys';
  import LoadState from '../../lib/components/LoadState.svelte';
  // Compare two versions — of this artifact, or this artifact against a
  // reference from the library. Side by side renders both with the same stage
  // the editor uses; Changes is a text diff of the sources (JSON pretty-printed
  // first). Restore puts the left version's content back as a NEW version
  // (the view confirms and saves) — history never rewinds.
  import { untrack } from 'svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Modal from '../../lib/components/Modal.svelte';
  import DiffView from '../../lib/components/DiffView.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { fetchContent } from '../../lib/api/design';
  import type { DesignArtifact, DesignVersion } from '../../lib/api/types';
  import { listVersionsPage } from './versionList.svelte';
  import ArtifactStage from './ArtifactStage.svelte';
  import { isJsonFormat, isTextFormat, versionAuthor } from './model';

  interface Props {
    left: CompareSide;
    right: CompareSide;
    /** The artifact open in the view — only its versions can be restored. */
    currentId: string;
    headId: string | null;
    /** The open design's approved version (its left side can be approved here). */
    approvedId?: string | null;
    canApprove?: boolean;
    meId: string | null | undefined;
    onclose: () => void;
    onrestore: (versionId: string, seq: number) => void;
    onapprove?: (versionId: string) => void;
  }
  let { left: initialLeft, right: initialRight, currentId, headId, approvedId = null, canApprove = false, meId, onclose, onrestore, onapprove }: Props = $props();

  let left = $state<CompareSide>(untrack(() => initialLeft));
  let right = $state<CompareSide>(untrack(() => initialRight));
  let mode = $state<'side' | 'changes'>('side');
  let innerH = $state(800);

  // Version lists per artifact (for the pickers), paged with independent error
  // state + retry (Codex UX #91 & #92) and a direct seq fallback for old versions.
  const VERSION_PAGE_SIZE = 200;
  let versionsOf = $state.raw<Record<string, DesignVersion[]>>({});
  let versionsTotalOf = $state.raw<Record<string, number | null>>({});
  let versionsErrorOf = $state.raw<Record<string, string | null>>({});
  let versionsLoading = $state<ReadonlySet<string>>(new Set());
  const inFlightVersions = new Set<string>();

  function fetchVersionsFor(id: string, append = false): void {
    if (inFlightVersions.has(id)) return;
    inFlightVersions.add(id);
    versionsLoading = new Set([...versionsLoading, id]);
    versionsErrorOf = { ...versionsErrorOf, [id]: null };
    const existing = append ? (versionsOf[id] ?? []) : [];
    void listVersionsPage(id, existing.length, VERSION_PAGE_SIZE).then(
      ({ items, total }) => {
        if (append && existing.length > 0) {
          const seen = new Set(existing.map((v) => v.id));
          versionsOf = { ...versionsOf, [id]: [...existing, ...items.filter((v) => !seen.has(v.id))] };
        } else {
          versionsOf = { ...versionsOf, [id]: items };
        }
        versionsTotalOf = { ...versionsTotalOf, [id]: total };
        versionsErrorOf = { ...versionsErrorOf, [id]: null };
      },
      (e) => {
        versionsErrorOf = { ...versionsErrorOf, [id]: loadErrorText(e) };
      },
    ).finally(() => {
      inFlightVersions.delete(id);
      const next = new Set(versionsLoading);
      next.delete(id);
      versionsLoading = next;
    });
  }

  $effect(() => {
    const ids = new Set([left.artifact.id, right.artifact.id]);
    untrack(() => {
      for (const id of ids) {
        if (versionsOf[id] !== undefined || versionsErrorOf[id] || inFlightVersions.has(id)) continue;
        fetchVersionsFor(id);
      }
    });
  });

  function swapSides(): void {
    const prevLeft = left;
    const prevLoadedL = loadedL;
    left = right;
    right = prevLeft;
    loadedL = loadedR;
    loadedR = prevLoadedL;
  }

  interface Loaded {
    key: string;
    text: string | null;
    blobUrl: string | null;
    seq: number | null;
    error: string | null;
  }
  let loadedL = $state.raw<Loaded | null>(null);
  let loadedR = $state.raw<Loaded | null>(null);
  /** Bumped by Retry: a side that failed loads again. */
  let retry = $state(0);

  const leftKey = $derived(`${left.artifact.id}:${left.versionId}`);
  const rightKey = $derived(`${right.artifact.id}:${right.versionId}`);
  const curL = $derived(loadedL?.key === leftKey ? loadedL : null);
  const curR = $derived(loadedR?.key === rightKey ? loadedR : null);

  function loader(side: () => CompareSide, set: (l: Loaded | null) => void, get: () => Loaded | null) {
    return () => {
      const s = side();
      const key = `${s.artifact.id}:${s.versionId}`;
      void retry;
      const had = untrack(get);
      if (had?.key === key && !had.error) return;
      if (had?.error) {
        if (had.blobUrl) URL.revokeObjectURL(had.blobUrl);
        set(null);
      }
      const asText = isTextFormat(s.artifact.format);
      let canceled = false;
      void fetchContent(s.artifact.id, { version: s.versionId, asText }).then(
        (c) => {
          if (canceled) {
            if (c.blobUrl) URL.revokeObjectURL(c.blobUrl);
            return;
          }
          const prev = untrack(get);
          if (prev?.blobUrl && prev.blobUrl !== c.blobUrl) URL.revokeObjectURL(prev.blobUrl);
          set({ key, text: c.text, blobUrl: c.blobUrl, seq: c.seq ?? null, error: null });
        },
        (e) => {
          if (!canceled) {
            const prev = untrack(get);
            if (prev?.blobUrl) URL.revokeObjectURL(prev.blobUrl);
            set({ key, text: null, blobUrl: null, seq: null, error: loadErrorText(e) });
          }
        },
      );
      return () => {
        canceled = true;
      };
    };
  }
  $effect(loader(() => left, (l) => (loadedL = l), () => loadedL));
  $effect(loader(() => right, (l) => (loadedR = l), () => loadedR));
  $effect(() => () => {
    if (loadedL?.blobUrl) URL.revokeObjectURL(loadedL.blobUrl);
    if (loadedR?.blobUrl) URL.revokeObjectURL(loadedR.blobUrl);
  });

  const textBoth = $derived(isTextFormat(left.artifact.format) && isTextFormat(right.artifact.format));
  function pretty(format: string, t: string | null): string {
    if (t == null) return '';
    if (!isJsonFormat(format)) return t;
    const parsed = safeJsonParseResult(t);
    return parsed.ok ? JSON.stringify(parsed.value, null, 2) : t;
  }

  function seqOf(side: CompareSide, loaded: Loaded | null): number | null {
    return versionsOf[side.artifact.id]?.find((v) => v.id === side.versionId)?.seq ?? loaded?.seq ?? null;
  }
  function hasMoreVersions(id: string): boolean {
    const list = versionsOf[id];
    const total = versionsTotalOf[id];
    if (!list) return false;
    return total != null ? list.length < total : list.length >= VERSION_PAGE_SIZE;
  }
  function labelOf(side: CompareSide, v: DesignVersion): string {
    const cur = side.artifact.id === currentId && v.id === headId ? ', current' : '';
    return `v${v.seq} (${versionAuthor(v, meId)}${cur})`;
  }

  const canRestore = $derived(left.artifact.id === currentId && left.versionId !== headId && seqOf(left, curL) != null);
  const canApproveLeft = $derived(canApprove && !!onapprove && left.artifact.id === currentId && left.versionId !== approvedId && seqOf(left, curL) != null);
  const loadFailed = $derived(curL?.error ?? curR?.error ?? null);
  const paneH = $derived(Math.max(260, Math.round(innerH * 0.58)));
</script>

<svelte:window bind:innerHeight={innerH} />

<Modal title="Compare versions" width={1180} {onclose}>
  <div class="cmp" data-testid="design-compare-modal">
    <div class="modes">
      <div class="segmented" role="tablist" aria-label="Compare mode">
        <button role="tab" aria-selected={mode === 'side'} tabindex={mode === 'side' ? 0 : -1} onkeydown={onTabKey} class:active={mode === 'side'} onclick={() => (mode = 'side')}>Side by side</button>
        <button role="tab" aria-selected={mode === 'changes'} tabindex={mode === 'changes' ? 0 : -1} onkeydown={onTabKey} class:active={mode === 'changes'} onclick={() => (mode = 'changes')}
          disabled={!textBoth} title={textBoth ? undefined : 'Changes compare text sources; images and models compare side by side'}>Changes</button>
      </div>
      <button class="btn small ghost swap-btn" onclick={swapSides} aria-label="Swap left and right versions" title="Swap left and right versions" data-testid="design-compare-swap">
        <Icon name="swap" size={12} /> Swap
      </button>
    </div>
    <div class="pickers">
      {#each [{ s: left, l: curL, set: (v: string) => (left = { ...left, versionId: v }), n: 'Left' }, { s: right, l: curR, set: (v: string) => (right = { ...right, versionId: v }), n: 'Right' }] as p (p.n)}
        {@const verErr = versionsErrorOf[p.s.artifact.id]}
        {@const verList = versionsOf[p.s.artifact.id] ?? []}
        {@const selectedInList = verList.some((v) => v.id === p.s.versionId)}
        {@const selectedSeq = seqOf(p.s, p.l)}
        <div class="picker-col">
          <div class="picker-row">
            <label class="picker">
              <span class="title" title={p.s.artifact.title}>{p.s.artifact.id === currentId ? '' : `${p.s.artifact.title} · `}</span>
              <select class="input" aria-label={`${p.n} version`} value={p.s.versionId} onchange={(e) => p.set((e.currentTarget as HTMLSelectElement).value)}>
                {#if !selectedInList}
                  <option value={p.s.versionId}>
                    {selectedSeq != null ? `v${selectedSeq}` : versionsLoading.has(p.s.artifact.id) ? 'Loading versions…' : 'Selected version'}
                  </option>
                {/if}
                {#each verList as v (v.id)}<option value={v.id}>{labelOf(p.s, v)}</option>{/each}
              </select>
            </label>
            {#if hasMoreVersions(p.s.artifact.id)}
              <button
                type="button"
                class="btn small ghost"
                disabled={versionsLoading.has(p.s.artifact.id)}
                onclick={() => fetchVersionsFor(p.s.artifact.id, true)}
              >
                {versionsLoading.has(p.s.artifact.id) ? 'Loading versions…' : 'Load older'}
              </button>
            {/if}
          </div>
          {#if verErr}
            <LoadState what="versions" variant="compact" error={verErr} empty onretry={() => fetchVersionsFor(p.s.artifact.id)} />
          {/if}
        </div>
      {/each}
    </div>
    {#if mode === 'side' || !textBoth}
      <div class="panes" style:height={`${paneH}px`}>
        {#each [{ s: left, l: curL }, { s: right, l: curR }] as p, i (i)}
          <div class="pane">
            {#if !p.l}
              <Skeleton rows={6} height={16} label="this version" />
            {:else if p.l.error}
              <div class="msg"><LoadState what="this version" variant="compact" error={p.l.error} empty onretry={() => retry++} /></div>
            {:else}
              {#key p.l.key}
                <ArtifactStage artifact={p.s.artifact} source={p.l.text} blobUrl={p.l.blobUrl} readonly compact />
              {/key}
            {/if}
          </div>
        {/each}
      </div>
    {:else}
      <div class="diff" style:height={`${paneH}px`}>
        {#if loadFailed}
          <div class="msg" data-testid="design-compare-error"><LoadState what="a version to compare" variant="compact" error={loadFailed} empty onretry={() => retry++} /></div>
        {:else if curL && curR}
          <DiffView before={pretty(left.artifact.format, curL.text)} after={pretty(right.artifact.format, curR.text)} mode="split" contextLines={4} />
        {:else}
          <Skeleton rows={8} height={16} label="the versions" />
        {/if}
      </div>
    {/if}
  </div>
  {#snippet footer()}
    {#if canApproveLeft}
      <button class="btn" onclick={() => onapprove?.(left.versionId)} data-testid="design-compare-approve">
        <Icon name="check" size={13} /> Approve v{seqOf(left, curL)}
      </button>
    {/if}
    {#if canRestore}
      <button class="btn" onclick={() => onrestore(left.versionId, seqOf(left, curL)!)} data-testid="design-restore">
        <Icon name="refresh" size={13} /> Restore v{seqOf(left, curL)}
      </button>
    {/if}
    <button class="btn primary" onclick={onclose}>Done</button>
  {/snippet}
</Modal>

<style>
  .cmp {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .modes {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 10px;
  }
  .pickers {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }
  .picker-col {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .picker-row {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .picker {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .picker .title {
    font-size: var(--fs-s);
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 50%;
  }
  .picker select {
    width: auto;
    max-width: 100%;
  }
  .panes {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }
  .pane,
  .diff {
    min-width: 0;
    min-height: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: auto;
    background: var(--surface-2);
    container-type: inline-size;
  }
  .msg {
    margin: 16px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  @media (max-width: 640px) {
    .pickers,
    .panes {
      grid-template-columns: 1fr;
    }
  }
</style>
