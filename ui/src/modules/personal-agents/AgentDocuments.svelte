<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import { personalAgents } from '../../lib/stores/personalAgents.svelte';
  import { personalAgentsApi } from '../../lib/api/personalAgents';
  import { listVaults } from '../../lib/api/vault';
  import type { PersonalAgentDocument, Vault } from '../../lib/api/types';
  import { renderMarkdownGfm } from '../../lib/md';
  import LoadState from '../../lib/components/LoadState.svelte';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { router } from '../../lib/router.svelte';
  import { focusFirstField, refocusEditTrigger } from '../../lib/inlineEdit';

  interface Props {
    agentId: string;
    workspaceId: string;
    kind: 'memory' | 'context';
    editable?: boolean;
    sharedWorkspace?: boolean;
  }
  let { agentId, workspaceId, kind, editable = false, sharedWorkspace = false }: Props = $props();
  let document = $state<PersonalAgentDocument | null>(null);
  let draft = $state('');
  let editing = $state(false);
  let loading = $state(true);
  let saving = $state(false);
  let error = $state('');
  let picker = $state<string | null>(null);
  let vaults = $state.raw<Vault[] | null>(null);
  let vaultId = $state('');
  let generation = 0;
  const label = $derived(kind === 'memory' ? 'Memory' : 'Context');
  const heading = $derived(kind === 'memory' ? 'What it remembers' : 'Background you give it');
  /** Sanitized (lib/md's allowlist), so safe for {@html}. */
  const html = $derived(document?.content ? renderMarkdownGfm(document.content) : '');
  $effect(() => router.guard(() => !saving));
  $effect(() => guardUnsaved(() => editing && draft !== (document?.content ?? ''), { what: 'this agent’s document' }));

  async function load() {
    const seq = ++generation;
    loading = true;
    error = '';
    try {
      const result = await personalAgentsApi.document(agentId, kind);
      if (seq !== generation) return;
      document = result;
      draft = result.content;
      editing = false;
    } catch (e) {
      if (seq === generation) error = `Couldn’t load the ${kind}. ${loadErrorText(e)}`;
    } finally { if (seq === generation) loading = false; }
  }
  $effect(() => {
    agentId; kind;
    void load();
    return () => { generation++; };
  });
  async function save() {
    if (!document || !editable || saving) return;
    const seq = generation;
    saving = true;
    error = '';
    try {
      const result = await personalAgentsApi.saveDocument(agentId, kind, { content: draft, version: document.version });
      if (seq !== generation) return;
      document = result;
      draft = result.content;
      editing = false;
      void refocusEditTrigger(`doc-${kind}`);
    } catch (e) {
      if (seq === generation) error = `Couldn’t save the ${kind}. ${loadErrorText(e)}`;
    } finally { if (seq === generation) saving = false; }
  }
  let targetRoom = $state('');
  let fact = $state('');
  const rooms = $derived(personalAgents.rooms.filter(r => r.room.workspace_id === workspaceId && r.members.includes(agentId)));
  function addSharedFact() {
    if (!fact.trim() || !rooms.some(r => r.room.id === targetRoom)) return;
    draft += `${draft && !draft.endsWith('\n') ? '\n' : ''}- [room:${targetRoom}] ${fact.trim()}\n`;
    fact = '';
  }
  async function chooseVault() {
    try { vaults = await listVaults(workspaceId); vaultId = String(vaults[0]?.id ?? ''); }
    catch (e) { error = `Couldn’t list Vaults. ${loadErrorText(e)}`; }
  }
  function addReference(path: string) {
    draft += `${draft && !draft.endsWith('\n') ? '\n' : ''}\n- Reference: ${path}\n`;
    picker = null;
  }
</script>

<section class="document" data-testid="agent-document">
  <h2>{heading}</h2>
  <p class="hint">{kind === 'memory'
    ? 'Notes the agent reads and updates between runs.'
    : 'Notes and file references it reads at the start of every run and new chat.'}</p>
  {#if kind === 'memory' && sharedWorkspace}<p class="hint">Agents using this same working folder share this memory file.</p>{/if}
  <LoadState what={label.toLowerCase()} variant="compact" {loading} error={document ? null : error} empty={!document} rows={3} onretry={() => void load()}>
    {#if error}<div class="error" use:announceShown={{ text: error, assertive: true }}>{error}</div>{/if}
    {#if document}
      {#if editing}
        <textarea dir="auto" aria-label={`${label} Markdown`} bind:value={draft} disabled={saving} spellcheck="false" use:focusFirstField></textarea>
        {#if kind === 'context'}
          <div class="actions">
            <button type="button" class="btn" disabled={saving} onclick={() => (picker = '')}>Add file reference…</button>
            <button type="button" class="btn" disabled={saving} onclick={chooseVault}>Add Vault reference…</button>
          </div>
          <details ontoggle={(e) => { if (e.currentTarget.open) void personalAgents.loadRooms(workspaceId); }}>
            <summary>Share a fact with an agent channel</summary>
            <p class="hint">After saving, members of this channel can retrieve the marked line. Remove the line to stop sharing. Learned notes stay out of channel recall.</p>
            <LoadState variant="compact" what="agent channels" error={personalAgents.roomsError} empty={!rooms.length} onretry={() => void personalAgents.loadRooms(workspaceId)}>
              {#snippet emptyView()}<p class="hint">Add this agent to a channel to share facts.</p>{/snippet}
              <div class="actions">
                <select class="input" aria-label="Channel for shared fact" bind:value={targetRoom}>
                  <option value="">Choose channel…</option>
                  {#each rooms as r (r.room.id)}<option value={r.room.id}>{r.room.name}</option>{/each}
                </select>
                <input class="input" dir="auto" aria-label="Shared fact" placeholder="One fact to share" bind:value={fact} />
                <button type="button" class="btn" disabled={saving || !targetRoom || !fact.trim()} onclick={addSharedFact}>Add to draft</button>
              </div>
            </LoadState>
          </details>
          {#if vaults}
            <div class="actions">
              <select class="input" aria-label="Vault" bind:value={vaultId}>{#each vaults as vault (vault.id)}<option value={String(vault.id)}>{vault.name}</option>{/each}</select>
              <button type="button" class="btn" disabled={!vaultId} onclick={() => (picker = vaults?.find((v) => String(v.id) === vaultId)?.root_path ?? '')}>Choose note…</button>
              {#if !vaults.length}<span class="hint">No Vaults in this workspace.</span>{/if}
            </div>
          {/if}
        {/if}
        <div class="actions">
          <button type="button" class="btn primary" disabled={saving} onclick={save}>{saving ? 'Saving…' : 'Save'}</button>
          <button type="button" class="btn" disabled={saving} onclick={() => { draft = document?.content ?? ''; editing = false; error = ''; void refocusEditTrigger(`doc-${kind}`); }}>Cancel</button>
          {#if error}<button type="button" class="btn" disabled={saving} onclick={load}>Load saved version</button>{/if}
        </div>
      {:else}
        {#if html}<div class="md-body" dir="auto">{@html html}</div>{:else}<p class="hint">Nothing yet.</p>{/if}
        <div class="actions">
          {#if editable}<button type="button" class="btn" data-edit-for={`doc-${kind}`} aria-label={`Edit ${label.toLowerCase()}`} onclick={() => (editing = true)}>Edit</button>{/if}
        </div>
      {/if}
    {/if}
  </LoadState>
</section>
{#if picker !== null}<FolderPicker title="Choose context reference" start={picker} files onpick={addReference} onclose={() => (picker = null)} />{/if}
<style>
  .document { padding: 16px; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-m); min-width: 0; }
  h2 { margin: 0 0 8px; font-size: var(--fs-l); font-weight: 600; }
  .hint { color: var(--text-dim); font-size: var(--fs-s); line-height: 1.5; }
  textarea { width: 100%; box-sizing: border-box; min-height: 280px; resize: vertical; padding: 10px; font-family: var(--font-mono); font-size: var(--fs-s); color: var(--text); background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius-s); }
  details { margin-block-start: 10px; font-size: var(--fs-s); }
  summary { cursor: pointer; }
  .actions input { min-inline-size: 0; max-inline-size: 100%; }
  .actions { display: flex; gap: 8px; flex-wrap: wrap; margin-top: 10px; }
  select { min-width: 0; max-width: 100%; }
  .error { color: var(--danger); margin: 10px 0; }
</style>
