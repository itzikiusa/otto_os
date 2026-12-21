<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { DiffResp, PrDetail } from '../../lib/api/types';
  import { formatNumber } from '../../lib/intlCache';
  import { onTabKey } from '../../lib/tabKeys';
  import { focusFirstField } from '../../lib/inlineEdit';
  import { openExternal } from '../../lib/external';
  import { plural } from '../../lib/plural';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { fileStat } from '../../lib/diff/diff-model';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import PrMetadata from './PrMetadata.svelte';
  import type { aiReviewTabIndicator } from './diffAiOverlay';
  import type { PrTabId } from './gitUiHelpers';
  import type { prStatusLine } from './prStatus';

  interface Props {
    pr: PrDetail;
    repoSlug: string;
    providerName: string;
    lead?: Snippet;
    children: Snippet;
    compactHead: boolean;
    phoneFiles: boolean;
    compactInfoOpen: boolean;
    status: ReturnType<typeof prStatusLine> | null;
    editMode: boolean;
    editTitle: string;
    busy: string;
    onEditKey: (e: KeyboardEvent) => void;
    diff: DiffResp | null;
    tabs: readonly { id: PrTabId; label: string }[];
    activeTab: PrTabId;
    aiTab: ReturnType<typeof aiReviewTabIndicator>;
    selectTab: (id: PrTabId) => void;
    generalCount: number;
    commitCount: number | null;
    prError: string | null;
    onretry: () => void;
  }
  let {
    pr, repoSlug, providerName, lead, children, compactHead, phoneFiles, compactInfoOpen,
    status, editMode, editTitle = $bindable(), busy, onEditKey, diff, tabs, activeTab, aiTab,
    selectTab, generalCount, commitCount, prError, onretry,
  }: Props = $props();

  const stateGlyph = (s: string): IconName => (s === 'merged' ? 'merge' : s === 'declined' ? 'x' : 'pr');

  const stats = $derived.by(() => {
    if (!diff) return null;
    let add = diff.total_added ?? 0;
    let del = diff.total_deleted ?? 0;
    if (diff.total_added == null || diff.total_deleted == null) {
      add = 0;
      del = 0;
      for (const f of diff.files) { const st = fileStat(f); add += st.add; del += st.del; }
    }
    return { files: diff.files.length, add, del };
  });
</script>

<header class="prd-head" class:compact={compactHead} class:reading={phoneFiles}>
  <div class="prd-row prd-row-top">
    {@render lead?.()}
    {#if phoneFiles}
      {#if status}<span class="prd-status" data-tone={status.tone} data-testid="pr-status">{status.words}</span>{/if}
    {:else}
      <button class="prd-repo link" onclick={() => openExternal(pr?.url)} title="Open on {providerName}">
        <span class="prd-slug">{repoSlug}</span>
        <span class="prd-num">#{pr.number}</span>
        <Icon name="external" size={12} />
      </button>
      {#if status}<span class="prd-status" data-tone={status.tone} data-testid="pr-status"><Icon name={stateGlyph(pr.state)} size={12} /> {status.words}</span>{/if}
      {#if compactHead}
        <h2 class="prd-title-inline" dir="auto" title={pr.title || `Pull request #${pr.number}`}>{pr.title || `Pull request #${pr.number}`}</h2>
      {:else}
        <span class="grow"></span>
      {/if}
    {/if}
    {@render children()}
  </div>

  {#if editMode}
    <input dir="auto" class="input prd-title-input" aria-label="Pull request title" bind:value={editTitle} disabled={busy === 'edit'} onkeydown={onEditKey} use:focusFirstField />
  {:else if !compactHead}
    <h2 class="prd-title" dir="auto">{pr.title || `Pull request #${pr.number}`}</h2>
  {/if}

  {#if !compactHead || (compactInfoOpen && !phoneFiles)}
    <PrMetadata {pr} {stats} />
  {/if}

  <div class="prd-row prd-tabs-row">
    <div class="segmented prd-tabs" role="tablist" aria-label="Pull request views" tabindex="-1" onkeydown={onTabKey}>
      {#each tabs as t (t.id)}
        <button role="tab" data-testid="pr-tab-{t.id}" aria-label={t.id === 'review' && aiTab.ariaSuffix ? `${t.label} (${aiTab.ariaSuffix})` : t.label} aria-selected={activeTab === t.id} tabindex={activeTab === t.id ? 0 : -1}
          class:active={activeTab === t.id} onclick={() => selectTab(t.id)}>
          {t.label}
          {#if t.id === 'summary' && generalCount > 0}<span class="prd-tab-count" aria-hidden="true">{generalCount}</span>{:else if t.id === 'timeline' && commitCount !== null}<span class="prd-tab-count" aria-hidden="true">{commitCount}</span>{:else if t.id === 'code' && stats}<span class="prd-tab-count" aria-hidden="true">{stats.files}</span>{:else if t.id === 'review'}{#if aiTab.running}<span class="prd-tab-dot" aria-hidden="true"></span>{/if}{#if aiTab.openCount > 0}<span class="prd-tab-count" data-tone={aiTab.tone} aria-hidden="true">{aiTab.openCount}</span>{/if}{/if}
        </button>
      {/each}
    </div>
    {#if compactHead && !compactInfoOpen && stats && !viewport.isMobile}
      <span class="grow"></span>
      <span class="prd-stats prd-stats-compact" title="{pr.source_branch} → {pr.target_branch}">
        PR total · {plural(stats.files, 'file')} <span class="add">+{formatNumber(stats.add)}</span> <span class="del">−{formatNumber(stats.del)}</span>
      </span>
    {/if}
  </div>
  {#if prError}<LoadState variant="compact" what="the latest pull request details" error={prError} empty={false} {onretry} />{/if}
</header>

<style>
  .prd-head { flex: none; display: flex; flex-direction: column; gap: 6px; padding: 12px 16px 0; border-block-end: 1px solid var(--separator); }
  .prd-head.compact { gap: 4px; padding: 6px 16px; }
  .prd-head.compact .prd-tabs { margin-block: 0; }
  .prd-row { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .prd-row-top { flex-wrap: wrap; row-gap: 6px; }
  .prd-repo { display: inline-flex; align-items: center; gap: 4px; min-width: min(14ch, 100%); overflow: hidden; font-size: var(--fs-s); color: var(--text-dim); }
  .prd-slug { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .prd-num { color: var(--success); font-variant-numeric: tabular-nums; }
  .prd-status { display: inline-flex; align-items: center; gap: 6px; font-size: var(--fs-m); font-weight: 600; white-space: nowrap; color: var(--text-dim); }
  .prd-status[data-tone='danger'] { color: var(--danger); } .prd-status[data-tone='warning'] { color: var(--warning); } .prd-status[data-tone='success'] { color: var(--success); }
  .prd-title { margin: 2px 0 0; font-size: var(--fs-xl); font-weight: 600; line-height: 1.25; overflow-wrap: anywhere; }
  .prd-title-inline { margin: 0; flex: 1 1 160px; min-width: 0; font-size: var(--fs-m); font-weight: 600; line-height: 1.25; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .prd-title-input { width: 100%; font-size: var(--fs-l); height: 32px; }
  .prd-stats { display: inline-flex; align-items: center; gap: 6px; white-space: nowrap; font-variant-numeric: tabular-nums; color: var(--text-dim); }
  .prd-stats-compact { font-size: var(--fs-xs); } .add { color: var(--success); } .del { color: var(--danger); }
  .prd-tabs-row { flex-wrap: wrap; } .prd-tabs { align-self: flex-start; margin-block: 6px 10px; } .prd-tab-count { margin-inline-start: 4px; font-size: var(--fs-xs); color: var(--text-dim); } .prd-tab-count[data-tone='danger'] { color: var(--danger); } .prd-tab-count[data-tone='warning'] { color: var(--warning); } .prd-tab-dot { display: inline-block; width: 6px; height: 6px; border-radius: 999px; background: var(--accent); margin-inline-start: 6px; vertical-align: middle; }
  .link { background: none; border: none; padding: 0; color: var(--accent-text); cursor: pointer; font: inherit; } .link:hover { text-decoration: underline; }
  .prd-repo.link { color: var(--text-dim); }

  @media (max-width: 1024px) {
    .prd-head { flex: none; min-height: auto; overflow: visible; }
    .prd-head { padding: 10px 12px 0; }
    .prd-head.reading { padding: 4px 8px; }
    .reading .prd-row-top { column-gap: 2px; }
    .reading .prd-status { flex: 1 1 0; min-inline-size: 8ch; font-size: var(--fs-s); }
    .prd-status { white-space: normal; overflow-wrap: anywhere; }
    .prd-tabs { max-inline-size: 100%; overflow-x: auto; overflow-y: hidden; scrollbar-width: none; }
    .prd-tabs button { min-block-size: 44px; }
    .prd-title-input { height: 38px; font-size: 16px; } /* ui-guards: allow — 16px stops iOS zoom-on-focus */
  }
</style>
