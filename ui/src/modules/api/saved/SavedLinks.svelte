<script lang="ts">
  // The headers or script presets one place of the open request uses, in
  // the order they count. Each opens to show what it holds; it is changed in
  // the dialog, for every request that uses it.
  import { untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { partSummary, slotKind, usedText, type SavedSlot } from '../../../lib/api/savedParts';
  import type { ApiSavedPart } from '../../../lib/api/types';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { savedAccess } from '../../../lib/stores/apiClient/savedAccess.svelte';
  import { savedParts } from '../../../lib/stores/apiClient/savedParts.svelte';
  import { typeLabel } from './logins';
  import { copyProblem, makeCopy, move, unlink } from './savedActions';

  let { slot }: { slot: SavedSlot } = $props();
  const kind = $derived(slotKind(slot));
  const ids = $derived(apiClient.draft.saved?.[slot] ?? []);
  const what = $derived(kind === 'headers' ? 'the headers presets' : 'the script presets');

  $effect(() => { void apiClient.wsId(); untrack(() => void savedParts.refresh()); });

  function more(e: MouseEvent, part: ApiSavedPart, at: number): void {
    const noCopy = copyProblem(slot, part);
    ctxMenu.show(e, [
      ...(ids.length > 1 ? [
        { label: 'Move up', icon: 'arrowUp', disabled: at === 0, action: () => move(slot, part.id, -1) },
        { label: 'Move down', icon: 'arrowDown', disabled: at === ids.length - 1, action: () => move(slot, part.id, 1) },
        { separator: true },
      ] : []),
      ...(apiClient.home.canEdit ? [{ label: 'Edit…', icon: 'edit', action: () => savedAccess.open(kind, part) }] : []),
      { label: 'Make a copy', icon: 'copy', disabled: !!noCopy, title: noCopy ?? 'The request gets its own version; later changes to the preset don’t reach it', action: () => makeCopy(slot, part) },
      { label: 'Remove from this request', icon: 'x', action: () => unlink(slot, part.id) },
    ]);
  }
</script>

<LoadState {what} variant="compact" rows={1} loading={savedParts.loading && !savedParts.loaded} error={savedParts.loaded ? null : savedParts.error} onretry={() => void savedParts.refresh()}>
  <ul class="links" aria-label={kind === 'headers' ? 'Headers presets in use' : slot === 'pre' ? 'Script presets before sending' : 'Script presets after the response'}>
    {#each ids as id, at (id)}
      {@const part = savedParts.byId.get(id)}
      <li>
        {#if part}
          <details>
            <summary><span class="arrow"><Icon name="chevronRight" size={12} /></span><span class="name">{part.name}</span><span class="about" dir="auto">{partSummary(part, typeLabel)}</span></summary>
            <div class="inside">
              {#if kind === 'headers'}
                <dl class="mono" dir="ltr">{#each part.data.headers ?? [] as row, i (i)}<div class:off={row.enabled === false}><dt>{row.key}</dt><dd>{row.value}</dd></div>{/each}</dl>
              {:else}
                <pre class="mono" dir="ltr">{part.data.code}</pre>
              {/if}
              {#if part.used_by}<p>{usedText(part.used_by).replace('used', 'Used')}</p>{/if}
            </div>
          </details>
          <button type="button" class="icon-btn" aria-haspopup="menu" aria-label="More actions for {part.name}" title="More actions" onclick={(e) => more(e, part, at)}><Icon name="more" size={14} /></button>
        {:else}
          <p class="gone"><Icon name="warning" size={13} />This preset no longer exists. The request can’t be sent with it.</p>
          <button type="button" class="btn small" onclick={() => unlink(slot, id)}>Remove</button>
        {/if}
      </li>
    {/each}
  </ul>
</LoadState>

<style>
  .links { list-style: none; margin: 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius-m); overflow: hidden; }
  li { display: flex; align-items: flex-start; gap: 4px; padding-inline-end: 4px; background: var(--surface-2); }
  li + li { border-block-start: 1px solid var(--separator); }
  details { flex: 1; min-inline-size: 0; }
  summary { display: flex; align-items: center; gap: 8px; min-block-size: 32px; padding-inline: 8px; cursor: pointer; list-style: none; font-size: var(--fs-s); }
  summary::-webkit-details-marker { display: none; }
  summary:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .arrow { display: inline-flex; flex: none; color: var(--text-dim); }
  details[open] .arrow { rotate: 90deg; }
  :global([dir='rtl']) details[open] .arrow { rotate: -90deg; }
  .name { flex: 0 1 auto; font-weight: 500; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .about { flex: 1 1 0; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text-dim); }
  .inside { padding-block: 4px 10px; padding-inline: 28px 12px; }
  .inside p { margin: 8px 0 0; font-size: var(--fs-s); color: var(--text-dim); }
  dl { margin: 0; font-size: var(--fs-s); }
  dl div { display: grid; grid-template-columns: minmax(0, 2fr) minmax(0, 3fr); gap: 8px; padding-block: 2px; }
  dt, dd { margin: 0; overflow-wrap: anywhere; user-select: text; }
  dt { color: var(--text-dim); }
  .off { text-decoration: line-through; color: var(--text-dim); }
  pre { margin: 0; max-block-size: 200px; overflow: auto; font-size: var(--fs-s); line-height: 1.5; white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
  .gone { flex: 1; display: flex; align-items: center; gap: 6px; margin: 0; padding: 8px; font-size: var(--fs-s); color: var(--danger); }
  li > button { margin-block: 4px; }
  @media (max-width: 640px), (pointer: coarse) {
    summary, li > button { min-block-size: 44px; }
    li > button { min-inline-size: 44px; margin-block: 0; }
  }
</style>
