<script lang="ts">
  import type { FileDiff } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { git } from '../../lib/stores/git.svelte';
  import { router } from '../../lib/router.svelte';
  import { buildIdeRoute } from './gitQuickJump';

  let { repoId, file, onmenu }: {
    repoId?: string;
    file: FileDiff;
    onmenu: (e: MouseEvent, route: string | null) => void;
  } = $props();
</script>

{#if !repoId || !viewport.isMobile}
  <button type="button" class="dfile-tools" data-find-skip title="Copy file path ({file.path})" aria-label="Copy path {file.path}"
    onclick={(e) => { e.stopPropagation(); void copyWithToast(file.path, 'Path'); }}><Icon name="copy" size={12} /></button>
{/if}
{#if repoId}
  {@const repoPath = git.allRepos.find((x) => x.id === repoId)?.path ?? git.repos.find((x) => x.id === repoId)?.path}
  {@const ideRoute = buildIdeRoute(repoPath, file.path, file.hunks[0]?.lines.find((l) => l.new_line != null)?.new_line)}
  {#if ideRoute && !viewport.isMobile}
    <button
      class="dfile-tools"
      data-find-skip
      title="Open in IDE"
      aria-label="Open {file.path} in IDE"
      onclick={(e) => { e.stopPropagation(); router.go(ideRoute); }}
    ><Icon name="ide" size={13} /></button>
  {/if}
  <button
    class="dfile-tools"
    title="File tools" aria-haspopup="menu"
    aria-label="File tools for {file.path}"
    onclick={(e) => {
      e.stopPropagation();
      onmenu(e, ideRoute);
    }}
  ><Icon name="more" size={13} /></button>
{/if}

<style>
  .dfile-tools {
    display: inline-flex;
    align-items: center;
    flex-shrink: 0;
    padding: 0 10px;
    border: none;
    background: none;
    color: var(--text-dim);
    cursor: pointer;
    font-size: var(--fs-m);
    line-height: 1;
  }
  .dfile-tools:hover {
    color: var(--accent-text);
  }
  @media (pointer: coarse) {
    .dfile-tools { justify-content: center; min-inline-size: 44px; }
  }
</style>
