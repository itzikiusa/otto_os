<script lang="ts">
  // Where the note lives and how long it is: the last line of the reading view,
  // and the status line under the editor.
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { formatNumber } from '../../lib/intlCache';
  import CreateStoryFromNoteButton from './CreateStoryFromNoteButton.svelte';
  import { VAULT_INT_FMT } from './graphTruncation';
  import { readingStats } from './noteDomHelpers';
  import { openNotePathMenu } from './noteMenus';
  import { vault } from './vault.svelte';

  let { bar = false }: { bar?: boolean } = $props();

  const path = $derived(vault.notePath ?? '');
  const crumb = $derived(path.split('/'));
  const link = $derived(`[[${path.replace(/\.md$/i, '')}]]`);
  const noteText = $derived(vault.editing ? vault.draft : (vault.note?.raw ?? ''));
  const stats = $derived(readingStats(noteText));
  const vaultCounts = $derived(`${VAULT_INT_FMT.format(vault.status?.notes ?? vault.current?.notes ?? 0)} notes · ${VAULT_INT_FMT.format(vault.status?.links ?? vault.current?.links ?? 0)} links`);
  const unresolved = $derived(vault.status?.unresolved ?? 0);
  const statsTitle = $derived(`${VAULT_INT_FMT.format(stats.words)} words · ~${stats.minutes} min read · ${VAULT_INT_FMT.format(noteText.length)} chars · ${vaultCounts}${unresolved ? ` · ${VAULT_INT_FMT.format(unresolved)} unresolved` : ''}`);
</script>

{#if vault.note && vault.current && vault.notePath}
  <div class="foot" class:bar data-note-chrome>
    <nav class="crumbs" aria-label="Note path" title={path} oncontextmenu={(e) => openNotePathMenu(e, path)}>
      {#each crumb as part, i (i)}
        {#if i < crumb.length - 1}<button type="button" class="c crumb-btn" title="Reveal folder in files" onclick={() => void vault.revealInTree(crumb.slice(0, i + 1).join('/'))}>{part}</button><span class="sep">/</span>{:else}<button type="button" class="c crumb-btn" title="Reveal note in files (right-click to copy wikilink)" onclick={() => void vault.revealInTree(path)}>{part.replace(/\.md$/i, '')}</button>{/if}
      {/each}
      <button type="button" class="icon-btn foot-action" aria-label="Copy wikilink" title={`Copy ${link}`} onclick={() => void copyWithToast(link, 'wikilink')}><Icon name="link" size={12} /></button>
    </nav>
    <span class="read-stats num" title={statsTitle}>{stats.label}<span class="char-count">{' · '}{formatNumber(noteText.length)} chars</span></span>
    <CreateStoryFromNoteButton vaultId={vault.current.id} notePath={vault.notePath} raw={vault.draft} metaTitle={vault.note.meta.title} />
  </div>
{/if}

<style>
  .foot { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-2) var(--sp-5); margin-block-start: var(--sp-8); font-size: var(--fs-xs); line-height: 1.4; color: var(--text-dim); }
  .foot.bar { flex: none; flex-wrap: nowrap; margin: 0; padding-block: 2px; padding-inline: var(--sp-5); border-block-start: 1px solid var(--separator); }
  .crumbs { display: flex; align-items: center; gap: 4px; flex: 1; min-inline-size: 110px; overflow: hidden; white-space: nowrap; }
  .c { min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; }
  .crumb-btn { padding: 0; border: 0; background: none; color: inherit; font: inherit; text-align: start; cursor: pointer; }
  .crumb-btn:hover { color: var(--accent-text); text-decoration: underline; }
  .sep, .read-stats { flex-shrink: 0; }
  .foot-action { inline-size: 22px; block-size: 22px; }
  @media (pointer: coarse), (max-width: 640px) {
    .crumb-btn, .foot-action { min-block-size: var(--hit-min); }
    .foot-action { min-inline-size: var(--hit-min); }
    .char-count { display: none; }
  }
</style>
