<script lang="ts">
  // Every preset, by kind: what it holds, who uses it, its form, and the way to
  // delete it without taking it from the requests that use it.
  import { untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Tabs from '../../../lib/components/Tabs.svelte';
  import { partSummary, usedText } from '../../../lib/api/savedParts';
  import type { ApiSavedKind, ApiSavedPart } from '../../../lib/api/types';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import type { SavedDialog } from '../../../lib/stores/apiClient/savedAccess.svelte';
  import { savedParts } from '../../../lib/stores/apiClient/savedParts.svelte';
  import PresetForm from './PresetForm.svelte';
  import PresetTags from './PresetTags.svelte';
  import { typeLabel } from './logins';
  import { removePart, renamePart } from './savedActions';

  let { start, onclose }: { start: SavedDialog; onclose: () => void } = $props();
  let kind = $state<ApiSavedKind>(untrack(() => start.kind));
  let form = $state.raw<ApiSavedPart | null>(untrack(() => start.edit ?? null));

  const KINDS: { id: ApiSavedKind; label: string; empty: string; how: string }[] = [
    { id: 'auth', label: 'Logins', empty: 'No login presets yet', how: 'Fill in a login in the Auth tab of a request and choose “Save as preset…”. An agent can make them for you too.' },
    { id: 'headers', label: 'Headers', empty: 'No headers presets yet', how: 'Fill in headers in the Headers tab of a request and choose “Save as preset…”. An agent can make them for you too.' },
    { id: 'script', label: 'Scripts', empty: 'No script presets yet', how: 'Write a script in the Scripts tab of a request and choose “Save as preset…”. An agent can make them for you too.' },
  ];
  const page = $derived(KINDS.find((k) => k.id === kind) ?? KINDS[0]);
  const rows = $derived(savedParts.of(kind));
  const tabs = $derived(KINDS.map(({ id, label }) => ({ id, label, count: savedParts.of(id).length ? String(savedParts.of(id).length) : undefined })));
  const canEdit = $derived(apiClient.home.canEdit);
  const reload = () => void savedParts.refresh();
  $effect(() => untrack(reload));

  function more(e: MouseEvent, part: ApiSavedPart): void {
    ctxMenu.show(e, [
      { label: 'Rename…', icon: 'edit', action: () => void renamePart(part) },
      { separator: true },
      { label: 'Delete…', icon: 'trash', danger: true, action: () => void removePart(part) },
    ]);
  }
</script>

{#if form}
  <!-- Opened for one preset, the dialog is that preset's: closing it goes back to the request. -->
  <PresetForm part={form} onback={start.edit ? undefined : () => (form = null)} {onclose} ondone={() => { if (start.edit) onclose(); else form = null; }} />
{:else}
  <Modal title="Presets" width={640} {onclose}>
    <div class="switch"><Tabs variant="pill" label="Kinds of preset" {tabs} value={kind} onchange={(id) => (kind = id)} idBase="api-presets" /></div>
    <div class="panel" role="tabpanel" id="api-presets-panel-{kind}" aria-labelledby="api-presets-tab-{kind}">
      <LoadState what="the presets" loading={savedParts.loading && !savedParts.loaded} error={savedParts.error} empty={!rows.length} onretry={reload}>
        {#snippet emptyView()}<EmptyState icon="layers" title={page.empty} body={page.how} />{/snippet}
        <ul>
          {#each rows as part (part.id)}
            <li>
              <div class="what">
                <div class="name"><span>{part.name}</span><PresetTags {part} /></div>
                <div class="about"><bdi>{partSummary(part, typeLabel)}</bdi></div>
                <div class="about">{usedText(part.used_by)[0].toUpperCase() + usedText(part.used_by).slice(1)}</div>
              </div>
              {#if canEdit}
                <button type="button" class="btn small" aria-label="{part.needs_key ? 'Enter the key of' : 'Edit'} {part.name}" onclick={() => (form = part)}>{part.needs_key ? 'Enter key' : 'Edit'}</button>
                <button type="button" class="icon-btn" aria-label="More actions for {part.name}" title="More actions" aria-haspopup="menu" onclick={(e) => more(e, part)}><Icon name="more" size={14} /></button>
              {/if}
            </li>
          {/each}
        </ul>
      </LoadState>
    </div>
    {#snippet footer()}<button type="button" class="btn" onclick={onclose}>Close</button>{/snippet}
  </Modal>
{/if}

<style>
  .switch :global(.otabs) { padding-inline: 0; }
  .panel { min-block-size: 220px; padding-block-start: 12px; }
  ul { list-style: none; margin: 0; padding: 0; border: 1px solid var(--border); border-radius: var(--radius-m); }
  li { display: flex; align-items: center; gap: 8px; padding: 10px 12px; }
  li + li { border-block-start: 1px solid var(--separator); }
  .what { flex: 1; min-inline-size: 0; }
  .name { display: flex; align-items: center; flex-wrap: wrap; gap: 6px; font-size: var(--fs-m); font-weight: 500; overflow-wrap: anywhere; }
  .about { font-size: var(--fs-s); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  @media (max-width: 640px), (pointer: coarse) { li button { min-block-size: 44px; min-inline-size: 44px; } }
</style>
