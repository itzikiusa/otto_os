<script module lang="ts">
  import { getDateTimeFormat, getNumberFormat } from '../../lib/intlCache';
  const PR_INT_FMT = getNumberFormat();
  const PR_FULL_FMT = getDateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'medium' });
  const fmtPrTime = (iso: string): string => { const d = new Date(iso); return Number.isNaN(d.getTime()) ? iso : PR_FULL_FMT.format(d); };
</script>

<script lang="ts">
  import type { PrDetail } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { plural } from '../../lib/plural';
  import { rel } from '../../lib/stores/now.svelte';
  import PrAvatar from './PrAvatar.svelte';

  let { pr, stats }: {
    pr: PrDetail;
    stats: { files: number; add: number; del: number } | null;
  } = $props();
</script>

<div class="prd-row prd-meta">
  <PrAvatar name={pr.author} />
  <span class="prd-author">{pr.author}</span>
  <span class="dim" title={fmtPrTime(pr.updated_at)}>
    {pr.created_at ? `opened ${rel(pr.created_at)} · ` : ''}updated {rel(pr.updated_at)}
  </span>
</div>
<div class="prd-row prd-branches">
  <span class="mono dim prd-branch" title="{pr.source_branch} → {pr.target_branch}">
    {pr.target_branch} <span class="dir-arrow" aria-label="from">←</span> {pr.source_branch}
  </span>
  <button type="button" class="icon-btn prd-copy-branch" aria-label="Copy source branch {pr.source_branch}" title="Copy source branch ({pr.source_branch})" onclick={() => void copyWithToast(pr.source_branch, 'Branch name')}><Icon name="copy" size={12} /></button>
  {#if stats}
    <span class="prd-stats" title="Files changed, lines added and deleted">
      <Icon name="file" size={12} /> {plural(stats.files, 'file')}
      <span class="add">+{PR_INT_FMT.format(stats.add)}</span>
      <span class="del">−{PR_INT_FMT.format(stats.del)}</span>
    </span>
  {/if}
</div>

<style>
  .prd-row { display: flex; align-items: center; gap: 8px; min-width: 0; }
  .prd-meta { font-size: var(--fs-s); } .prd-author { font-weight: 550; white-space: normal; overflow-wrap: anywhere; } .prd-meta .dim { white-space: normal; overflow-wrap: anywhere; }
  .prd-branches { font-size: var(--fs-s); } .prd-branch { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: normal; overflow-wrap: anywhere; } .prd-copy-branch { flex: none; color: var(--text-dim); }
  .prd-stats { display: inline-flex; align-items: center; gap: 6px; white-space: normal; overflow-wrap: anywhere; font-variant-numeric: tabular-nums; color: var(--text-dim); }
  .prd-meta, .prd-branches { flex-wrap: wrap; }
  .prd-branch { flex: 1; }
  .dir-arrow { display: inline-block; }
  :global([dir='rtl']) .dir-arrow { transform: scaleX(-1); }
  .add { color: var(--success); }
  .del { color: var(--danger); }
</style>
