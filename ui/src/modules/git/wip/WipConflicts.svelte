<script lang="ts">
  import type { FileChange, RepoStatusResp } from '../../../lib/api/types';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { takeSide } from './wipConflict';
  import { KIND_WORD, conflictWord, splitPath } from './wipTree';

  let { conflicted, repoId, onstatus, onresolve }: {
    conflicted: FileChange[];
    repoId: string;
    onstatus: (status: RepoStatusResp) => void;
    onresolve?: () => void;
  } = $props();
</script>

<section class="wp-conflicts" aria-label="Conflicts">
  <div class="wp-conflict-head">
    <Icon name="merge" size={12} />
    <span>Conflicts</span>
    <Badge tone="warn"><span class="num">{conflicted.length}</span></Badge>
    <span class="grow"></span>
    {#if onresolve}
      <button type="button" class="btn ghost small" onclick={() => onresolve?.()}>Open resolver</button>
    {/if}
  </div>
  {#each conflicted as c (c.path)}
    {@const parts = splitPath(c.path)}
    <div class="wp-crow">
      <span class="wp-ckind" title={KIND_WORD.conflicted} aria-hidden="true">!</span>
      <button class="wp-cname" onclick={() => onresolve?.()} title="Resolve {c.path} in the conflict resolver">
        <span class="wp-cfile" dir="ltr">{parts.name}</span>
        {#if parts.dir}<span class="wp-cdir" dir="ltr">{parts.dir}</span>{/if}{#if conflictWord(c.xy)}<span class="wp-cdir">{conflictWord(c.xy)}</span>{/if}
      </button>
      <button class="btn small ghost" title="Keep your version (ours)" onclick={() => void takeSide(repoId, c.path, 'ours', onstatus)}>Ours</button>
      <button class="btn small ghost" title="Keep their version (theirs)" onclick={() => void takeSide(repoId, c.path, 'theirs', onstatus)}>Theirs</button>
    </div>
  {/each}
</section>

<style>
  .grow { flex: 1; }
  /* Conflicts: a warning-tinted header and side-pick buttons instead of the
     stage checkbox (staging an unresolved file would bury its markers). */
  .wp-conflicts { padding-block-end: 4px; }
  .wp-conflict-head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: 30px;
    padding-inline: 10px 4px;
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .wp-conflict-head > :global(svg) { color: var(--warning); }
  .wp-crow {
    display: flex;
    align-items: center;
    gap: 6px;
    height: 30px;
    margin-inline: 4px;
    padding-inline: 8px 4px;
    border-radius: var(--radius-s);
  }
  .wp-crow:hover { background: var(--hover); }
  .wp-ckind {
    flex-shrink: 0;
    display: grid;
    place-items: center;
    width: 16px;
    height: 16px;
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--danger);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .wp-cname {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: 1;
    min-width: 0;
    height: 100%;
    padding: 0;
    border: none;
    background: transparent;
    color: var(--text);
    font: inherit;
    cursor: pointer;
    text-align: start;
  }
  .wp-cfile,
  .wp-cdir {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    unicode-bidi: isolate;
  }
  .wp-cfile {
    flex: 0 1 auto;
    font-size: var(--fs-m);
  }
  .wp-cdir {
    flex: 1 1 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }

  @media (pointer: coarse) {
    .wp-crow { min-block-size: 44px; }
    .wp-crow button { min-block-size: 44px; }
  }
</style>
